//! Filtered accessibility queries (`query_ui`, capability
//! `ax.query.filtered`): a deterministic walk over the bound target's
//! accessibility tree, filtering natively in the client so only compact
//! matches cross the wire. The raw tree never leaves the client.
//!
//! The OS backends already bound their walks (node/depth caps, deadlines)
//! and exclude secure subtrees; this module re-checks owner and secure on
//! every node, prunes by depth/visibility, and applies the role, text and
//! interactive filters during the walk.

use std::time::{Duration, Instant};

use crate::privacy::{AxNode, TargetBinding, dialog_text};
use crate::protocol::{AxQuery, AxQueryElement};

/// Nodes visited before the walk is cut (`truncated`).
const MAX_VISITED: usize = 4000;
/// Outline walks the whole page by design (headings below the fold are the
/// value) and a real article tree is ~9k nodes; the tree is already
/// materialized, so filtering it is cheap. The deadline still bounds it.
const MAX_VISITED_OUTLINE: usize = 20000;
/// Longest name/value sent in a match, in characters.
const MAX_TEXT_CHARS: usize = 200;

/// Default `timeout_ms` when the query omits one.
pub const DEFAULT_TIMEOUT_MS: u32 = 700;
/// Cap on the separate tree-materialization budget (ms).
pub const MATERIALIZE_CAP_MS: u64 = 4000;
/// Scale factor applied to `timeout_ms` for tree materialization.
pub const MATERIALIZE_SCALE: u64 = 6;
/// Cap on the separate filtering budget (ms), started after materialization.
pub const FILTER_CAP_MS: u64 = 500;

/// Split a query timeout into `(materialization_budget, filter_budget)`.
pub fn budgets(timeout_ms: Option<u32>) -> (Duration, Duration) {
    let raw = timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS) as u64;
    let materialize_ms = raw.saturating_mul(MATERIALIZE_SCALE).min(MATERIALIZE_CAP_MS).max(raw);
    let filter_ms = raw.min(FILTER_CAP_MS);
    (Duration::from_millis(materialize_ms), Duration::from_millis(filter_ms))
}

const INTERACTIVE: [&str; 21] = [
    "button",
    "checkbox",
    "radio",
    "menuitem",
    "menubutton",
    "popupbutton",
    "link",
    "disclosure",
    "tab",
    "field",
    "textarea",
    "searchfield",
    "combobox",
    "cell",
    "row",
    "slider",
    "incrementor",
    "colorwell",
    "document",
    "terminal",
    "list",
];

#[derive(Debug, Clone, PartialEq)]
pub struct QueryOutcome {
    pub matches: Vec<AxQueryElement>,
    pub truncated: bool,
    pub fallback_recommended: bool,
    pub error: Option<String>,
}

fn node_states(n: &AxNode, visible: bool) -> Vec<String> {
    let mut out = vec![if n.enabled { "enabled" } else { "disabled" }.to_string()];
    if visible {
        out.push("visible".to_string());
    }
    if n.focused {
        out.push("focused".to_string());
    }
    if n.selected {
        out.push("selected".to_string());
    }
    if n.checked {
        out.push("checked".to_string());
    }
    if n.expanded {
        out.push("expanded".to_string());
    }
    out
}

fn clip(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_TEXT_CHARS)
        .collect()
}

fn actions(role: &str) -> Vec<String> {
    let mut out: Vec<&str> = Vec::new();
    if matches!(
        role,
        "button"
            | "checkbox"
            | "radio"
            | "menuitem"
            | "menubutton"
            | "popupbutton"
            | "link"
            | "disclosure"
            | "tab"
            | "cell"
            | "row"
    ) {
        out.push("press");
    }
    if INTERACTIVE.contains(&role) {
        out.push("focus");
    }
    if matches!(role, "field" | "textarea" | "searchfield" | "combobox" | "slider") {
        out.push("set_value");
    }
    if matches!(role, "slider" | "incrementor") {
        out.push("increment");
        out.push("decrement");
    }
    if matches!(role, "menubutton" | "popupbutton" | "combobox") {
        out.push("show_menu");
    }
    out.iter().map(|s| s.to_string()).collect()
}

const VALUE_ROLES: [&str; 4] = ["field", "textarea", "searchfield", "combobox"];

/// Whether a filtered query needs field values (e.g. Windows ValuePattern).
/// Text search must read them (a field can match on its current value), as
/// must an explicit role filter that can match a value-bearing field and an
/// explicit `only_interactive=false` ("all") query. The default untargeted
/// pre-query and role filters excluding value-bearing fields skip the
/// cross-process value reads; their matches then carry no `value`.
pub fn needs_values(q: &AxQuery) -> bool {
    let roles_allow_field = q
        .roles
        .as_ref()
        .is_none_or(|roles| roles.iter().any(|r| VALUE_ROLES.contains(&r.as_str())));
    if !roles_allow_field {
        return false;
    }
    q.text_contains.is_some() || q.text_contains_any.is_some() || q.roles.is_some() || q.only_interactive == Some(false)
}

fn id_is(n: &AxNode, ids: &[&str]) -> bool {
    n.id.as_deref()
        .is_some_and(|id| ids.iter().any(|want| id.eq_ignore_ascii_case(want)))
}

fn is_chrome_container(n: &AxNode) -> bool {
    n.chrome || id_is(n, &["titlebar", "systemmenubar"])
}

/// Standard non-client window chrome. It stays matchable by explicit
/// queries, but never counts as client content for the fallback decision.
/// A caption Close button is chrome only under a chrome container or beside
/// Minimize/Maximize/Restore caption siblings (some frameworks expose the
/// caption buttons as direct window children with no title-bar container);
/// a client-area Close button on its own is content.
fn is_window_chrome(n: &AxNode, under_chrome: bool, caption_siblings: bool) -> bool {
    under_chrome
        || is_chrome_container(n)
        || n.role == "window"
        || (n.role == "button"
            && (id_is(n, &["minimize", "maximize", "restore"]) || (caption_siblings && id_is(n, &["close"]))))
}

/// Whether any of `children` is a Minimize/Maximize/Restore caption button.
fn has_caption_siblings(children: &[AxNode]) -> bool {
    children
        .iter()
        .any(|c| c.role == "button" && id_is(c, &["minimize", "maximize", "restore"]))
}

/// Semantic skeleton (`query_ui outline`): how a person reads a screen —
/// structure first, then drill in. Keeps window/document, landmarks,
/// headings, dialogs and named sections; unnamed wrapper groups are pruned
/// and their children promoted, so a thousand divs become the sections a
/// human would name. Each node carries descendant counts instead of its
/// content. `within` restricts any query to one named section's subtree.
const SEMANTIC: [&str; 15] = [
    "window",
    "document",
    "terminal",
    "heading",
    "navigation",
    "main",
    "banner",
    "contentinfo",
    "complementary",
    "region",
    "form",
    "table",
    "list",
    "search",
    "group",
];

/// Semantic container roles that `query_ui outline` can emit unnamed (or by
/// role), so `within="main"` / `within="table"` / `within="navigation"` resolve
/// even when the container carries no accessible name.
const WITHIN_ROLES: [&str; 13] = [
    "window",
    "document",
    "terminal",
    "navigation",
    "main",
    "banner",
    "contentinfo",
    "complementary",
    "region",
    "form",
    "table",
    "list",
    "search",
];

fn node_name(n: &AxNode) -> Option<String> {
    [&n.title, &n.label, &n.placeholder]
        .into_iter()
        .flatten()
        .find(|s| !s.trim().is_empty())
        .cloned()
}

fn find_within<'a>(roots: &[&'a AxNode], needle: &str, binding: TargetBinding) -> Option<&'a AxNode> {
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let mut best: Option<(u8, &AxNode)> = None;
    let mut stack: Vec<&AxNode> = roots.iter().rev().copied().collect();
    while let Some(n) = stack.pop() {
        if n.secure || n.owner != Some(binding) {
            continue;
        }
        if n.children.is_empty() {
            continue;
        }
        // Exact name (0) > exact semantic container role (1) > prefix name (2) >
        // substring name (3). This keeps `within="main"` on the `<main>` landmark
        // instead of matching a prefix-named container like `"Main menu"`.
        let name_rank = node_name(n).and_then(|name| {
            let lower = name.to_lowercase();
            if lower == needle {
                Some(0)
            } else if lower.starts_with(&needle) {
                Some(2)
            } else if lower.contains(&needle) {
                Some(3)
            } else {
                None
            }
        });
        let role_rank = (!n.chrome
            && ((WITHIN_ROLES.contains(&n.role.as_str()) && n.role == needle) || (n.dialog && needle == "dialog")))
            .then_some(1);
        let rank = match (name_rank, role_rank) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if let Some(rank) = rank {
            if best.is_none_or(|(r, _)| rank < r) {
                best = Some((rank, n));
            }
            if rank == 0 {
                break;
            }
        }
        stack.extend(n.children.iter().rev());
    }
    best.map(|(_, n)| n)
}

/// Whether `roots` already contains any non-chrome client node matching the
/// visibility/interactivity filter. Used when `within` misses so a nonexistent
/// section name on a rich tree returns 0 matches without falsely flagging
/// `fallback_recommended` (which would trigger a 200ms lazy-tree retry).
fn has_client_content(
    roots: &[AxNode],
    binding: TargetBinding,
    frame: [u32; 2],
    only_visible: bool,
    only_interactive: bool,
    max_depth: usize,
    deadline: Instant,
) -> (bool, bool) {
    let mut visited = 0usize;
    type Item<'a> = (&'a AxNode, usize, bool, bool);
    let mut stack: Vec<Item> = roots.iter().rev().map(|n| (n, 0, false, false)).collect();
    while let Some((n, depth, under_chrome, caption_siblings)) = stack.pop() {
        visited += 1;
        if visited > MAX_VISITED {
            return (false, false);
        }
        if visited % 64 == 0 && Instant::now() >= deadline {
            return (false, true);
        }
        if n.secure || n.owner != Some(binding) {
            continue;
        }
        let (cx, cy) = (n.rect[0] + n.rect[2] / 2, n.rect[1] + n.rect[3] / 2);
        let visible =
            n.rect[2] > 0 && n.rect[3] > 0 && cx >= 0 && cy >= 0 && cx < frame[0] as i64 && cy < frame[1] as i64;
        let interactive = INTERACTIVE.contains(&n.role.as_str());
        let next_under_chrome = under_chrome || is_chrome_container(n);
        let chrome = is_window_chrome(n, under_chrome, caption_siblings);
        if (!only_visible || visible) && (!only_interactive || interactive) && !chrome {
            return (true, false);
        }
        if depth < max_depth {
            let child_caption_siblings = has_caption_siblings(&n.children);
            stack.extend(
                n.children
                    .iter()
                    .rev()
                    .map(|c| (c, depth + 1, next_under_chrome, child_caption_siblings)),
            );
        }
    }
    (false, Instant::now() >= deadline)
}

fn descendant_summary(n: &AxNode, binding: TargetBinding) -> Option<String> {
    let (mut links, mut buttons, mut fields, mut headings, mut rows) = (0, 0, 0, 0, 0);
    let mut stack: Vec<&AxNode> = n.children.iter().collect();
    while let Some(c) = stack.pop() {
        if c.secure || c.owner != Some(binding) {
            continue;
        }
        match c.role.as_str() {
            "link" => links += 1,
            "button" | "checkbox" | "radio" | "tab" | "menuitem" => buttons += 1,
            "field" | "textarea" | "searchfield" | "combobox" => fields += 1,
            "heading" => headings += 1,
            "row" | "cell" => rows += 1,
            _ => {}
        }
        stack.extend(c.children.iter());
    }
    let parts: Vec<String> = [
        (headings, "headings"),
        (links, "links"),
        (buttons, "controls"),
        (fields, "fields"),
        (rows, "rows"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, label)| format!("{count} {label}"))
    .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn is_outline_semantic(n: &AxNode, name: Option<&str>) -> bool {
    n.dialog
        || (SEMANTIC.contains(&n.role.as_str())
            && (n.role != "group" || name.is_some())
            && (name.is_some() || matches!(n.role.as_str(), "window" | "document" | "main")))
}

fn run_outline(
    roots: &[&AxNode],
    binding: TargetBinding,
    frame: [u32; 2],
    max_results: usize,
    deadline: Instant,
) -> QueryOutcome {
    let mut matches: Vec<AxQueryElement> = Vec::new();
    let mut truncated = false;
    let mut timed_out = false;
    let mut visited = 0usize;
    // (node, semantic depth, dialog text)
    let mut stack: Vec<(&AxNode, u32, Option<String>)> = roots.iter().rev().map(|n| (*n, 0, None)).collect();
    while let Some((n, depth, dialog)) = stack.pop() {
        visited += 1;
        if visited > MAX_VISITED_OUTLINE {
            truncated = true;
            break;
        }
        if visited % 64 == 0 && Instant::now() >= deadline {
            truncated = true;
            timed_out = true;
            break;
        }
        if n.secure || n.owner != Some(binding) || n.chrome {
            continue;
        }
        let name = node_name(n);
        let semantic = is_outline_semantic(n, name.as_deref());
        let child_depth = if semantic { depth + 1 } else { depth };
        let child_dialog = if n.dialog {
            Some(dialog_text(n, binding))
                .filter(|t| !t.is_empty())
                .or(dialog.clone())
        } else {
            dialog.clone()
        };
        if semantic {
            if matches.len() >= max_results.saturating_mul(4) {
                truncated = true;
                break;
            }
            let visible = n.rect[2] > 0 && n.rect[3] > 0;
            matches.push(AxQueryElement {
                id: matches.len() as u32 + 1,
                role: if n.dialog && n.role == "group" {
                    "region".into()
                } else {
                    n.role.clone()
                },
                name: name.as_deref().map(clip).filter(|v| !v.is_empty()),
                label: None,
                placeholder: None,
                help: None,
                ancestor: None,
                dialog: dialog.clone(),
                value: None,
                bounds: n.rect,
                states: node_states(n, visible),
                supported_actions: actions(&n.role),
                depth: Some(depth),
                summary: descendant_summary(n, binding),
            });
            let _ = frame;
        }
        stack.extend(
            n.children
                .iter()
                .rev()
                .filter(|c| !c.children.is_empty() || is_outline_semantic(c, node_name(c).as_deref()))
                .map(|c| (c, child_depth, child_dialog.clone())),
        );
    }
    if Instant::now() >= deadline {
        // The backend walk may have returned a partial tree at the deadline
        // (or overrun it): say so instead of presenting a window-only
        // skeleton as the whole page.
        truncated = true;
        timed_out = true;
    }
    // A skeleton with no content section (window/document only) that was
    // cut short is a timeout, not an outline: recommend vision rather than
    // letting the planner loop on an empty map. A partial outline that did
    // reach content stays usable, honestly marked truncated.
    if matches.len() > max_results {
        truncated = true;
        // Prioritize content-bearing skeleton nodes over chrome/landmark
        // repetition when capped, preserving document order within tiers.
        let tier = |r: &str| match r {
            "window" | "document" | "main" => 0,
            "heading" | "table" => 1,
            "navigation" | "form" | "search" => 2,
            _ => 3,
        };
        let mut indexed: Vec<(usize, AxQueryElement)> = matches.into_iter().enumerate().collect();
        indexed.sort_by_key(|(i, m)| (tier(&m.role), *i));
        indexed.truncate(max_results);
        indexed.sort_by_key(|(i, _)| *i);
        matches = indexed.into_iter().map(|(_, m)| m).collect();
        for (i, m) in matches.iter_mut().enumerate() { m.id = i as u32 + 1; }
    }
    let contentless = matches.iter().all(|m| matches!(m.role.as_str(), "window" | "document"));
    let error = if matches.is_empty() {
        Some(if timed_out { "ax_timeout" } else { "ax_unavailable" }.to_string())
    } else if truncated && contentless {
        Some("ax_timeout".to_string())
    } else {
        None
    };
    QueryOutcome {
        fallback_recommended: error.is_some(),
        matches,
        truncated,
        error,
    }
}

/// Run a filtered query over `roots` (the bound target's tree, rects in
/// frame pixels). `deadline` bounds the walk; on expiry partial matches
/// return with `truncated`, or `ax_timeout` when there are none.
pub fn run_query(
    roots: &[AxNode],
    binding: TargetBinding,
    frame: [u32; 2],
    q: &AxQuery,
    deadline: Instant,
) -> QueryOutcome {
    let max_results_early = (q.max_results.unwrap_or(40) as usize).clamp(1, 150);
    let scoped: Vec<&AxNode> = match &q.within {
        Some(within) => find_within(&roots.iter().collect::<Vec<_>>(), within, binding)
            .map(|n| vec![n])
            .unwrap_or_default(),
        None => roots.iter().collect(),
    };
    if q.outline == Some(true) {
        return run_outline(&scoped, binding, frame, max_results_early, deadline);
    }
    let only_visible = q.only_visible.unwrap_or(true);
    let only_interactive = q.only_interactive.unwrap_or(true);
    let max_depth = (q.max_depth.unwrap_or(24) as usize).min(32);
    let max_results = (q.max_results.unwrap_or(40) as usize).clamp(1, 150);
    if q.within.is_some() && scoped.is_empty() {
        let (rich, timed_out) = has_client_content(
            roots,
            binding,
            frame,
            only_visible,
            only_interactive,
            max_depth,
            deadline,
        );
        return QueryOutcome {
            matches: Vec::new(),
            truncated: timed_out,
            fallback_recommended: !rich || timed_out,
            error: timed_out.then(|| "ax_timeout".to_string()),
        };
    }
    // One walk, several needles: text_contains_any lets a single query
    // look for a heading, a label and a value at once. Matches are ranked
    // exact > prefix > substring (then term order) before the cap, so a
    // common substring cannot crowd out the exact heading asked for.
    let needles: Vec<String> = q
        .text_contains
        .iter()
        .chain(q.text_contains_any.iter().flatten())
        .map(|t| t.to_lowercase())
        .collect();
    let mut matches: Vec<AxQueryElement> = Vec::new();
    let mut ranks: Vec<(u8, usize)> = Vec::new();
    let mut truncated = false;
    let mut timed_out = false;
    // Nodes that passed visibility/interactive before role/text filtering,
    // excluding standard window chrome: zero means the tree has no client
    // content to act on (canvas-only), so vision should take over. A targeted
    // filter matching nothing in a rich tree is not a fallback case.
    let mut relevant = 0usize;
    let mut visited = 0usize;
    // Each node with its nearest named ancestor and the dialog text it sits
    // in, as in the element table: the safety gate reads both.
    type Item<'a> = (&'a AxNode, usize, Option<String>, Option<String>, bool, bool);
    let mut stack: Vec<Item> = scoped
        .iter()
        .rev()
        .copied()
        .map(|n| (n, 0, None, None, false, false))
        .collect();
    while let Some((n, depth, ancestor, dialog, under_chrome, caption_siblings)) = stack.pop() {
        visited += 1;
        if visited > MAX_VISITED {
            truncated = true;
            break;
        }
        if visited % 64 == 0 && Instant::now() >= deadline {
            truncated = true;
            timed_out = true;
            break;
        }
        if n.secure || n.owner != Some(binding) {
            continue; // the whole subtree, as in the element table
        }
        let (cx, cy) = (n.rect[0] + n.rect[2] / 2, n.rect[1] + n.rect[3] / 2);
        let visible =
            n.rect[2] > 0 && n.rect[3] > 0 && cx >= 0 && cy >= 0 && cx < frame[0] as i64 && cy < frame[1] as i64;
        let interactive = INTERACTIVE.contains(&n.role.as_str());
        let name = [&n.title, &n.label, &n.placeholder, &n.id]
            .into_iter()
            .flatten()
            .find(|s| !s.trim().is_empty())
            .cloned();
        let next_under_chrome = under_chrome || is_chrome_container(n);
        let chrome = is_window_chrome(n, under_chrome, caption_siblings);
        if (!only_visible || visible) && (!only_interactive || interactive) {
            if !chrome {
                relevant += 1;
            }
            let role_ok = q.roles.as_ref().is_none_or(|roles| roles.iter().any(|r| r == &n.role));
            let rank = if needles.is_empty() {
                Some((2, 0))
            } else {
                let fields: Vec<String> = [&n.title, &n.label, &n.placeholder, &n.id, &n.value]
                    .into_iter()
                    .flatten()
                    .map(|s| s.to_lowercase())
                    .collect();
                needles
                    .iter()
                    .enumerate()
                    .filter_map(|(i, needle)| {
                        fields
                            .iter()
                            .filter_map(|f| {
                                if f == needle {
                                    Some((0, i))
                                } else if f.starts_with(needle.as_str()) {
                                    Some((1, i))
                                } else if f.contains(needle.as_str()) {
                                    Some((2, i))
                                } else {
                                    None
                                }
                            })
                            .min()
                    })
                    .min()
            };
            if role_ok
                && let Some(rank) = rank
                && (name.is_some() || interactive)
            {
                if matches.len() >= 150 {
                    truncated = true;
                    break;
                }
                ranks.push(rank);
                let states = node_states(n, visible);
                let clipped = |v: &Option<String>| v.as_deref().map(clip).filter(|s| !s.is_empty());
                matches.push(AxQueryElement {
                    id: matches.len() as u32 + 1,
                    role: n.role.clone(),
                    name: name.as_deref().map(clip).filter(|s| !s.is_empty()),
                    label: clipped(&n.label).filter(|v| Some(v) != name.as_ref()),
                    placeholder: clipped(&n.placeholder).filter(|v| Some(v) != name.as_ref()),
                    // Windows stores UIA help text in `label`; Linux stores
                    // the AT-SPI description there. Either is the tooltip
                    // the gate reads as help.
                    help: clipped(&n.label).filter(|v| Some(v) != name.as_ref()),
                    ancestor: if name.is_none() {
                        ancestor.as_deref().map(clip).filter(|s| !s.is_empty())
                    } else {
                        None
                    },
                    dialog: dialog.as_deref().map(clip).filter(|s| !s.is_empty()),
                    value: clipped(&n.value),
                    bounds: n.rect,
                    states,
                    supported_actions: actions(&n.role),
                    depth: None,
                    summary: None,
                });
            }
        }
        if depth < max_depth {
            let own = n
                .title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .or(n.label.as_deref());
            let child_ancestor = if n.role == "window" {
                None
            } else {
                own.map(clip).filter(|t| !t.is_empty()).or(ancestor)
            };
            let own_dialog = n.dialog.then(|| dialog_text(n, binding)).filter(|t| !t.is_empty());
            let child_dialog = own_dialog.or(dialog);
            let child_caption_siblings = has_caption_siblings(&n.children);
            stack.extend(n.children.iter().rev().map(|c| {
                (
                    c,
                    depth + 1,
                    child_ancestor.clone(),
                    child_dialog.clone(),
                    next_under_chrome,
                    child_caption_siblings,
                )
            }));
        } else if !n.children.is_empty() {
            truncated = true;
        }
    }
    if !timed_out && Instant::now() >= deadline {
        // The backend walk may have returned a partial tree at the deadline
        // (or overrun it): the result is truncated even on a small tree.
        truncated = true;
        timed_out = true;
    }
    let error = (timed_out && matches.is_empty()).then(|| "ax_timeout".to_string());
    // Chrome stays matchable: an explicit text query that found its chrome
    // control (e.g. text "close") is a success, not a fallback case. A
    // chrome-only tree under any other query still recommends vision.
    if matches.len() > max_results {
        let mut paired: Vec<((u8, usize), AxQueryElement)> = ranks.into_iter().zip(matches).collect();
        paired.sort_by_key(|(rank, _)| *rank);
        paired.truncate(max_results);
        matches = paired.into_iter().map(|(_, m)| m).collect();
        for (i, m) in matches.iter_mut().enumerate() {
            m.id = i as u32 + 1;
        }
        truncated = true;
    }
    let explicit_hit = !needles.is_empty() && !matches.is_empty();
    let fallback_recommended = error.is_some() || (relevant == 0 && !explicit_hit);
    QueryOutcome {
        matches,
        truncated,
        fallback_recommended,
        error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const APP: TargetBinding = TargetBinding {
        pid: 42,
        start_time: 1000,
    };
    const OTHER: TargetBinding = TargetBinding { pid: 7, start_time: 5 };

    fn node(role: &str, title: &str, rect: [i64; 4]) -> AxNode {
        AxNode {
            role: role.into(),
            title: Some(title.into()),
            enabled: true,
            owner: Some(APP),
            rect,
            ..Default::default()
        }
    }

    fn query() -> AxQuery {
        AxQuery {
            query_id: "q".into(),
            app: None,
            app_name: None,
            roles: None,
            text_contains: None,
            text_contains_any: None,
            outline: None,
            within: None,
            only_visible: Some(true),
            only_interactive: Some(true),
            max_depth: Some(12),
            max_results: Some(40),
            timeout_ms: Some(400),
        }
    }

    fn run(roots: &[AxNode], q: &AxQuery) -> QueryOutcome {
        run_query(roots, APP, [1280, 800], q, Instant::now() + Duration::from_secs(5))
    }

    #[test]
    fn filters_by_role_text_visibility_and_interactive() {
        let mut root = node("window", "App", [0, 0, 1280, 800]);
        root.children = vec![
            node("button", "Search", [700, 130, 68, 28]),
            node("button", "Cancel", [600, 130, 68, 28]),
            node("text", "Search results", [10, 200, 300, 20]),
            node("button", "Offscreen", [5000, 130, 68, 28]),
            node("field", "Search", [10, 10, 200, 24]),
        ];
        let mut q = query();
        q.roles = Some(vec!["button".into()]);
        q.text_contains = Some("search".into());
        let out = run(&[root], &q);
        assert_eq!(out.matches.len(), 1);
        assert_eq!(out.matches[0].name.as_deref(), Some("Search"));
        assert_eq!(out.matches[0].bounds, [700, 130, 68, 28]);
        assert_eq!(out.matches[0].states, ["enabled", "visible"]);
        assert_eq!(out.matches[0].supported_actions, ["press", "focus"]);
        assert!(!out.fallback_recommended && !out.truncated && out.error.is_none());
    }

    #[test]
    fn secure_and_other_process_subtrees_are_never_listed() {
        let mut secure = node("field", "Password", [10, 10, 200, 24]);
        secure.secure = true;
        secure.value = Some("hunter2".into());
        secure.children = vec![node("button", "Reveal", [220, 10, 60, 24])];
        let mut other = node("button", "Other app", [10, 50, 80, 24]);
        other.owner = Some(OTHER);
        let out = run(&[secure, other], &query());
        assert!(out.matches.is_empty());
        assert!(out.fallback_recommended);
    }

    #[test]
    fn empty_targeted_match_in_rich_tree_is_not_fallback() {
        let root = node("button", "Save", [10, 10, 80, 24]);
        let mut q = query();
        q.text_contains = Some("nonexistent".into());
        let out = run(&[root], &q);
        assert!(out.matches.is_empty() && !out.fallback_recommended);
    }

    #[test]
    fn max_results_and_depth_truncate() {
        let mut root = node("window", "App", [0, 0, 1280, 800]);
        root.children = (0..10)
            .map(|i| node("button", &format!("B{i}"), [10 + i * 90, 10, 80, 24]))
            .collect();
        let mut q = query();
        q.max_results = Some(3);
        let out = run(&[root.clone()], &q);
        assert_eq!(out.matches.len(), 3);
        assert!(out.truncated);
        q.max_results = Some(40);
        q.max_depth = Some(0);
        let out = run(&[root], &q);
        assert!(out.matches.is_empty() && out.truncated);
    }

    #[test]
    fn deadline_returns_partial_or_timeout() {
        let mut root = node("window", "App", [0, 0, 1280, 800]);
        root.children = (0..500)
            .map(|i| node("group", &format!("G{i}"), [0, 0, 100, 100]))
            .collect();
        let out = run_query(&[root], APP, [1280, 800], &query(), Instant::now());
        assert!(out.truncated);
        assert_eq!(out.error.as_deref(), Some("ax_timeout"));
        assert!(out.fallback_recommended);
    }
    #[test]
    fn matches_carry_dialog_and_ancestor_for_the_gate() {
        let mut dialog = node("group", "Delete report", [50, 50, 300, 200]);
        dialog.dialog = true;
        dialog.children = vec![
            node("text", "This cannot be undone.", [60, 80, 200, 20]),
            node("button", "OK", [60, 200, 80, 24]),
        ];
        let mut toolbar = node("group", "Message actions", [0, 300, 200, 40]);
        toolbar.children = vec![node("button", "", [10, 310, 30, 20])];
        let mut root = node("window", "App", [0, 0, 1280, 800]);
        root.children = vec![dialog, toolbar];
        let out = run(&[root], &query());
        let ok = out.matches.iter().find(|m| m.name.as_deref() == Some("OK")).unwrap();
        assert_eq!(ok.dialog.as_deref(), Some("Delete report This cannot be undone."));
        let unnamed = out.matches.iter().find(|m| m.name.is_none()).unwrap();
        assert_eq!(unnamed.ancestor.as_deref(), Some("Message actions"));
    }
    fn chrome_only_window() -> AxNode {
        let chrome = |role: &str, title: &str, rect: [i64; 4]| {
            let mut n = node(role, title, rect);
            n.chrome = true;
            n
        };
        let mut root = node("window", "Canvas", [0, 0, 640, 480]);
        root.children = vec![
            chrome("menuitem", "System", [8, 8, 24, 24]),
            chrome("button", "Minimize", [540, 8, 30, 24]),
            chrome("button", "Maximize", [572, 8, 30, 24]),
            chrome("button", "Close", [604, 8, 30, 24]),
        ];
        root
    }

    #[test]
    fn chrome_only_window_recommends_fallback() {
        let root = chrome_only_window();
        let out = run(std::slice::from_ref(&root), &query());
        assert_eq!(out.matches.len(), 4);
        assert!(out.fallback_recommended);
        assert!(out.error.is_none());

        let mut btn_q = query();
        btn_q.roles = Some(vec!["button".into()]);
        let out = run(&[root], &btn_q);
        assert_eq!(out.matches.len(), 3);
        assert!(out.fallback_recommended);
    }

    #[test]
    fn explicit_query_still_finds_window_chrome() {
        let root = chrome_only_window();
        let mut q = query();
        q.roles = Some(vec!["button".into()]);
        q.text_contains = Some("close".into());
        let out = run(&[root], &q);
        assert_eq!(out.matches.len(), 1);
        assert_eq!(out.matches[0].name.as_deref(), Some("Close"));
        assert!(!out.fallback_recommended);
    }

    #[test]
    fn chrome_plus_content_does_not_recommend_fallback() {
        let mut root = chrome_only_window();
        root.children.push(node("button", "Save", [20, 80, 80, 28]));
        let out = run(std::slice::from_ref(&root), &query());
        assert!(!out.fallback_recommended);

        let mut miss = query();
        miss.text_contains = Some("missing".into());
        let out = run(&[root], &miss);
        assert!(out.matches.is_empty() && !out.fallback_recommended);
    }

    #[test]
    fn chrome_only_with_only_interactive_false_still_recommends_fallback() {
        let root = chrome_only_window();
        let mut q = query();
        q.only_interactive = Some(false);
        let out = run(&[root], &q);
        assert!(out.fallback_recommended);
    }

    #[test]
    fn needs_values_skips_when_unneeded() {
        let default_q = query();
        assert!(!needs_values(&default_q));

        let mut buttons = query();
        buttons.roles = Some(vec!["button".into()]);
        assert!(!needs_values(&buttons));
        buttons.text_contains = Some("save".into());
        assert!(!needs_values(&buttons));

        let mut field = query();
        field.roles = Some(vec!["field".into()]);
        assert!(needs_values(&field));

        let mut text = query();
        text.text_contains = Some("alice".into());
        assert!(needs_values(&text));

        let mut all = query();
        all.only_interactive = Some(false);
        assert!(needs_values(&all), "explicit all query reads values");

        let mut mixed = query();
        mixed.roles = Some(vec!["button".into(), "combobox".into()]);
        assert!(needs_values(&mixed));
    }

    #[test]
    fn expired_deadline_on_small_tree_returns_timeout() {
        let empty = run_query(&[], APP, [1280, 800], &query(), Instant::now());
        assert!(empty.truncated);
        assert_eq!(empty.error.as_deref(), Some("ax_timeout"));
        assert!(empty.fallback_recommended);

        let one = node("group", "OnlyOne", [0, 0, 100, 100]);
        let small = run_query(&[one], APP, [1280, 800], &query(), Instant::now());
        assert!(small.truncated);
        assert_eq!(small.error.as_deref(), Some("ax_timeout"));
        assert!(small.fallback_recommended);
    }

    #[test]
    fn expired_outline_is_truncated_timeout_not_empty_map() {
        // Live Einstein failure: backend walk overran the deadline and the
        // outline came back window-only with truncated=false, so the
        // planner looped on an empty skeleton.
        let mut root = node("window", "Albert Einstein - Wikipedia", [0, 0, 1000, 800]);
        let mut partial = node("group", "", [0, 0, 1000, 800]);
        partial.title = None;
        root.children = vec![partial];
        let mut q = query();
        q.outline = Some(true);
        let out = run_query(&[root], APP, [1000, 800], &q, Instant::now());
        assert!(out.truncated);
        assert_eq!(out.error.as_deref(), Some("ax_timeout"));
        assert!(out.fallback_recommended);
    }

    #[test]
    fn caption_close_without_title_bar_container_is_still_chrome() {
        // Some frameworks expose Minimize/Maximize/Close as direct window
        // children with no title-bar container and no chrome flag.
        let caption = |title: &str, id: &str, x: i64| {
            let mut n = node("button", title, [x, 8, 30, 24]);
            n.id = Some(id.into());
            n
        };
        let mut root = node("window", "Canvas", [0, 0, 640, 480]);
        root.children = vec![
            caption("Minimize", "Minimize", 540),
            caption("Maximize", "Maximize", 572),
            caption("Close", "Close", 604),
        ];
        let out = run(std::slice::from_ref(&root), &query());
        assert_eq!(out.matches.len(), 3);
        assert!(out.fallback_recommended, "caption-only window is canvas-only");

        let mut q = query();
        q.text_contains = Some("close".into());
        let out = run(&[root], &q);
        assert_eq!(out.matches.len(), 1);
        assert!(!out.fallback_recommended);
    }

    #[test]
    fn client_area_close_button_alone_is_content() {
        let mut close = node("button", "Close", [20, 80, 80, 28]);
        close.id = Some("Close".into());
        let mut root = node("window", "App", [0, 0, 640, 480]);
        root.children = vec![close];
        let out = run(&[root], &query());
        assert_eq!(out.matches.len(), 1);
        assert!(!out.fallback_recommended);
    }
    #[test]
    fn outline_prunes_wrappers_and_within_drills_in() {
        // div soup: unnamed groups around a document with a heading, a
        // contents navigation and an infobox table.
        let mut nav = node("navigation", "Contents", [0, 100, 200, 300]);
        nav.children = vec![
            node("link", "Life and career", [0, 110, 100, 20]),
            node("link", "Legacy", [0, 140, 100, 20]),
        ];
        let mut table = node("table", "Infobox", [600, 100, 300, 400]);
        let mut born = node("row", "Born", [600, 120, 300, 20]);
        born.children = vec![node("cell", "14 March 1879", [700, 120, 200, 20])];
        table.children = vec![born];
        let mut doc = node("document", "Albert Einstein", [0, 0, 1000, 800]);
        doc.children = vec![
            node("heading", "Albert Einstein", [200, 20, 400, 40]),
            nav,
            table,
            node("text", "A paragraph nobody asked for", [200, 200, 500, 60]),
        ];
        let mut wrap = node("group", "", [0, 0, 1000, 800]);
        wrap.title = None;
        let mut wrap2 = wrap.clone();
        wrap2.children = vec![doc];
        wrap.children = vec![wrap2];
        let mut root = node("window", "Albert Einstein - Wikipedia", [0, 0, 1000, 800]);
        root.children = vec![wrap];

        let mut q = query();
        q.outline = Some(true);
        let out = run(&[root.clone()], &q);
        for m in &out.matches {
            println!(
                "{}#{} {} {:?} ({})",
                "  ".repeat(m.depth.unwrap_or(0) as usize),
                m.id,
                m.role,
                m.name.as_deref().unwrap_or(""),
                m.summary.as_deref().unwrap_or("-")
            );
        }
        let roles: Vec<&str> = out.matches.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, ["window", "document", "heading", "navigation", "table"]);
        assert_eq!(out.matches[3].depth, Some(2));
        assert_eq!(out.matches[3].summary.as_deref(), Some("2 links"));
        assert!(!out.fallback_recommended);

        // Drill in: only the infobox subtree is searched.
        let mut q = query();
        q.within = Some("Infobox".into());
        q.text_contains = Some("Born".into());
        q.only_interactive = Some(false);
        let out = run(&[root], &q);
        assert_eq!(out.matches.len(), 1);
        assert_eq!(out.matches[0].name.as_deref(), Some("Born"));
    }
    #[test]
    fn outline_of_a_div_soup_page_reads_like_a_map() {
        // A realistic page: hundreds of unnamed wrappers, paragraphs and
        // links around a handful of semantic sections.
        let wrap = |child: AxNode| {
            let mut g = node("group", "", [0, 0, 1000, 800]);
            g.title = None;
            g.children = vec![child];
            g
        };
        let section = |title: &str, links: usize| {
            let mut nav = node("navigation", title, [0, 0, 200, 300]);
            nav.children = (0..links)
                .map(|i| node("link", &format!("{title} link {i}"), [0, i as i64 * 20, 100, 20]))
                .collect();
            wrap(wrap(nav))
        };
        let mut main = node("main", "", [200, 0, 800, 800]);
        main.title = None;
        main.children = vec![
            wrap(node("heading", "Albert Einstein", [200, 20, 400, 40])),
            wrap(node("text", "Long paragraph...", [200, 80, 600, 100])),
            wrap(node("heading", "Life and career", [200, 200, 300, 30])),
            wrap(node("text", "More prose...", [200, 240, 600, 100])),
            wrap(node("heading", "Legacy", [200, 400, 300, 30])),
        ];
        let mut doc = node("document", "Albert Einstein", [0, 0, 1000, 800]);
        doc.children = vec![section("Contents", 38), wrap(main), section("Languages", 235)];
        let mut root = node("window", "Albert Einstein - Wikipedia", [0, 0, 1000, 800]);
        root.children = vec![wrap(wrap(doc))];
        let mut q = query();
        q.outline = Some(true);
        let out = run(&[root], &q);
        for m in &out.matches {
            println!(
                "{}#{} {} {:?} ({})",
                "  ".repeat(m.depth.unwrap_or(0) as usize),
                m.id,
                m.role,
                m.name.as_deref().unwrap_or(""),
                m.summary.as_deref().unwrap_or("-")
            );
        }
        assert_eq!(out.matches.len(), 8);
        assert!(!out.fallback_recommended);
    }

    #[test]
    fn budgets_scale_materialization_and_cap_filtering() {
        assert_eq!(budgets(None), (Duration::from_millis(4000), Duration::from_millis(500)));
        assert_eq!(
            budgets(Some(50)),
            (Duration::from_millis(300), Duration::from_millis(50))
        );
        assert_eq!(
            budgets(Some(400)),
            (Duration::from_millis(2400), Duration::from_millis(400))
        );
        assert_eq!(
            budgets(Some(5000)),
            (Duration::from_millis(5000), Duration::from_millis(500))
        );
    }

    #[test]
    fn outline_deadline_expiry_marks_truncated_or_timeout() {
        let mut root = node("window", "App", [0, 0, 1280, 800]);
        root.children = vec![
            node("heading", "Intro", [20, 40, 300, 30]),
            node("heading", "History", [20, 120, 300, 30]),
        ];
        let mut q = query();
        q.outline = Some(true);
        let partial = run_query(&[root], APP, [1280, 800], &q, Instant::now());
        assert!(partial.truncated);
        assert!(partial.error.is_none());
        assert!(!partial.matches.is_empty());
        assert!(!partial.fallback_recommended);

        let empty = run_query(&[], APP, [1280, 800], &q, Instant::now());
        assert!(empty.truncated);
        assert_eq!(empty.error.as_deref(), Some("ax_timeout"));
        assert!(empty.fallback_recommended);
    }

    #[test]
    fn outline_keeps_below_fold_headings() {
        let mut root = node("window", "App", [0, 0, 1280, 800]);
        root.children = vec![
            node("heading", "Top Heading", [20, 40, 300, 30]),
            node("heading", "Below Fold", [20, 3000, 300, 30]),
        ];
        let mut q = query();
        q.outline = Some(true);
        let out = run(&[root], &q);
        let names: Vec<_> = out.matches.iter().filter_map(|m| m.name.as_deref()).collect();
        assert_eq!(names, ["App", "Top Heading", "Below Fold"]);
        assert!(!out.truncated);
        assert!(out.error.is_none());
    }

    #[test]
    fn reports_focused_selected_checked_and_expanded_states() {
        let mut checked_box = node("checkbox", "Newsletter", [10, 10, 120, 24]);
        checked_box.checked = true;
        checked_box.focused = true;

        let unchecked_box = node("checkbox", "Terms", [10, 40, 120, 24]);

        let mut radio_pro = node("radio", "Pro", [10, 70, 80, 24]);
        radio_pro.selected = true;

        let mut combo_open = node("combobox", "Country", [10, 100, 160, 24]);
        combo_open.expanded = true;

        let combo_closed = node("combobox", "Language", [10, 130, 160, 24]);

        let mut disabled_checked = node("checkbox", "Locked", [10, 160, 120, 24]);
        disabled_checked.enabled = false;
        disabled_checked.checked = true;

        let mut offscreen_checked = node("checkbox", "Below", [10, 2000, 120, 24]);
        offscreen_checked.checked = true;

        let mut root = node("window", "Form", [0, 0, 1280, 800]);
        root.children = vec![
            checked_box,
            unchecked_box,
            radio_pro,
            combo_open,
            combo_closed,
            disabled_checked,
            offscreen_checked,
        ];

        let mut q = query();
        q.only_visible = Some(false);
        let out = run(&[root], &q);
        let states_of = |name: &str| {
            out.matches
                .iter()
                .find(|m| m.name.as_deref() == Some(name))
                .unwrap()
                .states
                .clone()
        };
        assert_eq!(states_of("Newsletter"), ["enabled", "visible", "focused", "checked"]);
        assert_eq!(states_of("Terms"), ["enabled", "visible"]);
        assert_eq!(states_of("Pro"), ["enabled", "visible", "selected"]);
        assert_eq!(states_of("Country"), ["enabled", "visible", "expanded"]);
        assert_eq!(states_of("Language"), ["enabled", "visible"]);
        assert_eq!(states_of("Locked"), ["disabled", "visible", "checked"]);
        assert_eq!(states_of("Below"), ["enabled", "checked"]);
    }

    #[test]
    fn outline_reports_node_states_without_non_protocol_hidden() {
        let mut region = node("region", "Details", [10, 50, 300, 200]);
        region.expanded = true;
        region.focused = true;
        let zero_rect = node("heading", "HiddenSize", [10, 10, 0, 0]);
        let mut root = node("window", "App", [0, 0, 1280, 800]);
        root.children = vec![region, zero_rect];

        let mut q = query();
        q.outline = Some(true);
        let out = run(&[root], &q);
        let details = out
            .matches
            .iter()
            .find(|m| m.name.as_deref() == Some("Details"))
            .unwrap();
        assert_eq!(details.states, ["enabled", "visible", "focused", "expanded"]);
        let hidden = out
            .matches
            .iter()
            .find(|m| m.name.as_deref() == Some("HiddenSize"))
            .unwrap();
        assert_eq!(hidden.states, ["enabled"]);
    }

    #[test]
    fn within_matches_unnamed_semantic_landmark_roles_over_prefix_names() {
        let mut main_menu = node("navigation", "Main menu", [0, 0, 200, 300]);
        main_menu.children = vec![node("text", "Navigation item", [10, 20, 100, 20])];

        let mut main = node("main", "", [200, 0, 800, 800]);
        main.title = None;
        main.children = vec![
            node("heading", "Albert Einstein", [220, 20, 400, 40]),
            node("text", "(14 March 1879", [220, 80, 300, 20]),
        ];

        let mut table = node("table", "", [700, 100, 300, 400]);
        table.title = None;
        table.children = vec![node("cell", "14 March 1879", [720, 120, 200, 20])];

        let mut dialog = node("group", "", [300, 200, 300, 200]);
        dialog.title = None;
        dialog.dialog = true;
        dialog.children = vec![node("button", "Confirm", [350, 320, 80, 24])];

        let mut root = node("window", "Albert Einstein - Wikipedia", [0, 0, 1280, 800]);
        root.children = vec![main_menu, main, table, dialog];

        // `within="main"` must hit the unnamed `<main>` landmark, not `"Main menu"`.
        let mut q = query();
        q.within = Some("main".into());
        q.roles = Some(vec!["text".into()]);
        q.only_interactive = Some(false);
        let out = run(std::slice::from_ref(&root), &q);
        assert_eq!(out.matches.len(), 1);
        assert_eq!(out.matches[0].name.as_deref(), Some("(14 March 1879"));
        assert!(!out.fallback_recommended);

        // Exact container name `"Main menu"` still resolves directly.
        let mut q_menu = query();
        q_menu.within = Some("Main menu".into());
        q_menu.roles = Some(vec!["text".into()]);
        q_menu.only_interactive = Some(false);
        let out = run(std::slice::from_ref(&root), &q_menu);
        assert_eq!(out.matches.len(), 1);
        assert_eq!(out.matches[0].name.as_deref(), Some("Navigation item"));

        // `within="table"` and `within="dialog"` also resolve unnamed semantic containers.
        let mut q_table = query();
        q_table.within = Some("table".into());
        q_table.roles = Some(vec!["cell".into()]);
        let out = run(std::slice::from_ref(&root), &q_table);
        assert_eq!(out.matches.len(), 1);
        assert_eq!(out.matches[0].name.as_deref(), Some("14 March 1879"));

        let mut q_dialog = query();
        q_dialog.within = Some("dialog".into());
        q_dialog.roles = Some(vec!["button".into()]);
        let out = run(&[root], &q_dialog);
        assert_eq!(out.matches.len(), 1);
        assert_eq!(out.matches[0].name.as_deref(), Some("Confirm"));
    }

    #[test]
    fn missed_within_in_rich_tree_does_not_recommend_fallback() {
        let mut root = node("window", "Albert Einstein - Wikipedia", [0, 0, 1280, 800]);
        root.children = vec![
            node("cell", "Born", [700, 120, 80, 20]),
            node("cell", "14 March 1879", [790, 120, 200, 20]),
        ];
        // `"Born"` is a leaf cell, so `within="Born"` misses; the tree has rich
        // client content, so fallback must stay false (no bogus retry/screenshot).
        let mut q = query();
        q.within = Some("Born".into());
        q.roles = Some(vec!["cell".into()]);
        let out = run(&[root], &q);
        assert!(out.matches.is_empty());
        assert!(!out.fallback_recommended);
        assert!(out.error.is_none());
        assert!(!out.truncated);

        // On a chrome-only tree, missed `within` still recommends fallback so lazy retry runs.
        let chrome_root = chrome_only_window();
        let out = run(&[chrome_root], &q);
        assert!(out.matches.is_empty());
        assert!(out.fallback_recommended);
        assert!(out.error.is_none());
    }
}
