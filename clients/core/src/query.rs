//! Filtered accessibility queries (`query_ui`, capability
//! `ax.query.filtered`): a deterministic walk over the bound target's
//! accessibility tree, filtering natively in the client so only compact
//! matches cross the wire. The raw tree never leaves the client.
//!
//! The OS backends already bound their walks (node/depth caps, deadlines)
//! and exclude secure subtrees; this module re-checks owner and secure on
//! every node, prunes by depth/visibility, and applies the role, text and
//! interactive filters during the walk.

use std::time::Instant;

use crate::privacy::{AxNode, TargetBinding};
use crate::protocol::{AxQuery, AxQueryElement};

/// Nodes visited before the walk is cut (`truncated`).
const MAX_VISITED: usize = 4000;
/// Longest name/value sent in a match, in characters.
const MAX_TEXT_CHARS: usize = 200;

const INTERACTIVE: [&str; 20] = [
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
];

#[derive(Debug, Clone, PartialEq)]
pub struct QueryOutcome {
    pub matches: Vec<AxQueryElement>,
    pub truncated: bool,
    pub fallback_recommended: bool,
    pub error: Option<String>,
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
/// Skipped when `roles` exclude value-bearing fields, or on a default
/// untargeted query with no `text_contains` and no explicit `roles`.
pub fn needs_values(q: &AxQuery) -> bool {
    let roles_allow_field = q
        .roles
        .as_ref()
        .is_none_or(|roles| roles.iter().any(|r| VALUE_ROLES.contains(&r.as_str())));
    if !roles_allow_field {
        return false;
    }
    q.text_contains.is_some() || q.roles.is_some()
}

fn is_chrome_container(n: &AxNode) -> bool {
    n.chrome
        || n.id
            .as_deref()
            .is_some_and(|id| matches!(id.to_ascii_lowercase().as_str(), "titlebar" | "systemmenubar"))
}

fn is_window_chrome(n: &AxNode, under_chrome: bool) -> bool {
    under_chrome
        || is_chrome_container(n)
        || n.role == "window"
        || (n.role == "button"
            && n.id
                .as_deref()
                .is_some_and(|id| matches!(id.to_ascii_lowercase().as_str(), "minimize" | "maximize" | "restore")))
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
    let only_visible = q.only_visible.unwrap_or(true);
    let only_interactive = q.only_interactive.unwrap_or(true);
    let max_depth = q.max_depth.unwrap_or(12) as usize;
    let max_results = (q.max_results.unwrap_or(40) as usize).clamp(1, 150);
    let needle = q.text_contains.as_deref().map(|t| t.to_lowercase());
    let mut matches: Vec<AxQueryElement> = Vec::new();
    let mut truncated = false;
    let mut timed_out = false;
    // Nodes that passed visibility/interactive before role/text filtering,
    // excluding standard window chrome: zero means the tree has no client
    // content to act on (canvas-only), so vision should take over. A targeted
    // filter matching nothing in a rich tree is not a fallback case.
    let mut relevant = 0usize;
    let mut visited = 0usize;
    let mut stack: Vec<(&AxNode, usize, bool)> = roots.iter().rev().map(|n| (n, 0, false)).collect();
    while let Some((n, depth, under_chrome)) = stack.pop() {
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
        let next_under_chrome = under_chrome || is_chrome_container(n);
        let chrome = is_window_chrome(n, under_chrome);
        let (cx, cy) = (n.rect[0] + n.rect[2] / 2, n.rect[1] + n.rect[3] / 2);
        let visible =
            n.rect[2] > 0 && n.rect[3] > 0 && cx >= 0 && cy >= 0 && cx < frame[0] as i64 && cy < frame[1] as i64;
        let interactive = INTERACTIVE.contains(&n.role.as_str());
        if (!only_visible || visible) && (!only_interactive || interactive) {
            if !chrome {
                relevant += 1;
            }
            let role_ok = q.roles.as_ref().is_none_or(|roles| roles.iter().any(|r| r == &n.role));
            let name = [&n.title, &n.label, &n.placeholder, &n.id]
                .into_iter()
                .flatten()
                .find(|s| !s.trim().is_empty())
                .cloned();
            let text_ok = needle.as_ref().is_none_or(|needle| {
                [&n.title, &n.label, &n.placeholder, &n.id, &n.value]
                    .into_iter()
                    .flatten()
                    .any(|s| s.to_lowercase().contains(needle.as_str()))
            });
            if role_ok && text_ok && (name.is_some() || interactive) {
                if matches.len() >= max_results {
                    truncated = true;
                    break;
                }
                let mut states = vec![if n.enabled { "enabled" } else { "disabled" }.to_string()];
                if visible {
                    states.push("visible".to_string());
                }
                matches.push(AxQueryElement {
                    id: matches.len() as u32 + 1,
                    role: n.role.clone(),
                    name: name.as_deref().map(clip).filter(|s| !s.is_empty()),
                    value: n.value.as_deref().map(clip).filter(|s| !s.is_empty()),
                    bounds: n.rect,
                    states,
                    supported_actions: actions(&n.role),
                });
            }
        }
        if depth < max_depth {
            stack.extend(n.children.iter().rev().map(|c| (c, depth + 1, next_under_chrome)));
        } else if !n.children.is_empty() {
            truncated = true;
        }
    }
    if !timed_out && Instant::now() >= deadline {
        truncated = true;
        timed_out = true;
    }
    let error = (timed_out && matches.is_empty()).then(|| "ax_timeout".to_string());
    let explicit_hit = q.text_contains.is_some() && !matches.is_empty();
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
}
