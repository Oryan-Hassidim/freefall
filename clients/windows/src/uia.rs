//! UI Automation elements to the core's normalized accessibility nodes. Pure:
//! the real backend reads these fields with IUIAutomation (cached properties,
//! a cache request scoped to the target's top-level windows) and hands them
//! here, so the mapping and the privacy rules are tested on any OS.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use freefall_client_core::backend::{AxAction, TreeOptions, TreeRead};
use freefall_client_core::privacy::{AxNode, TargetBinding};
use freefall_client_core::protocol::AxElement;

/// UIA_*ControlTypeId values.
pub mod control {
    pub const BUTTON: i32 = 50000;
    pub const CHECK_BOX: i32 = 50002;
    pub const COMBO_BOX: i32 = 50003;
    pub const EDIT: i32 = 50004;
    pub const HYPERLINK: i32 = 50005;
    pub const IMAGE: i32 = 50006;
    pub const LIST_ITEM: i32 = 50007;
    pub const LIST: i32 = 50008;
    pub const MENU_ITEM: i32 = 50011;
    pub const PROGRESS_BAR: i32 = 50012;
    pub const RADIO_BUTTON: i32 = 50013;
    pub const SCROLL_BAR: i32 = 50014;
    pub const SLIDER: i32 = 50015;
    pub const SPINNER: i32 = 50016;
    pub const TAB_ITEM: i32 = 50019;
    pub const TEXT: i32 = 50020;
    pub const TOOL_TIP: i32 = 50022;
    pub const TREE: i32 = 50023;
    pub const TREE_ITEM: i32 = 50024;
    pub const CUSTOM: i32 = 50025;
    pub const GROUP: i32 = 50026;
    pub const THUMB: i32 = 50027;
    pub const DATA_GRID: i32 = 50028;
    pub const DATA_ITEM: i32 = 50029;
    pub const DOCUMENT: i32 = 50030;
    pub const SPLIT_BUTTON: i32 = 50031;
    pub const WINDOW: i32 = 50032;
    pub const PANE: i32 = 50033;
    pub const TABLE: i32 = 50036;
    pub const TITLE_BAR: i32 = 50037;
    pub const SEPARATOR: i32 = 50038;
}

/// Semantic role from AriaRole when the browser/app provides one: this is
/// what makes headings and landmarks visible to `query_ui outline`.
pub fn semantic_role(aria_role: &str) -> Option<&'static str> {
    match aria_role.trim().to_ascii_lowercase().as_str() {
        "heading" => Some("heading"),
        "navigation" => Some("navigation"),
        "main" => Some("main"),
        "banner" => Some("banner"),
        "contentinfo" => Some("contentinfo"),
        "complementary" => Some("complementary"),
        "region" => Some("region"),
        "form" => Some("form"),
        "table" | "grid" | "treegrid" => Some("table"),
        "list" | "listbox" => Some("list"),
        "search" => Some("search"),
        _ => None,
    }
}

pub fn role(control_type: i32) -> &'static str {
    use control::*;
    match control_type {
        BUTTON | SPLIT_BUTTON => "button",
        EDIT => "field",
        DOCUMENT => "document", // a whole page or document: not a text field for the focus floor
        HYPERLINK => "link",
        TAB_ITEM => "tab",
        MENU_ITEM => "menuitem",
        DATA_ITEM => "cell",
        LIST_ITEM | TREE_ITEM => "row",
        TABLE | DATA_GRID => "table",
        LIST => "list",
        CHECK_BOX => "checkbox",
        RADIO_BUTTON => "radio",
        COMBO_BOX => "combobox",
        SLIDER | SPINNER => "slider",
        TEXT => "text",
        IMAGE => "image",
        WINDOW => "window",
        _ => "group",
    }
}

/// UIA_*PropertyId values the backend's one cache request holds. The value
/// (ValuePattern.Value) is deliberately not cached: it is read afterwards for
/// text fields only, and never for a password field or anything under it.
pub mod property {
    pub const BOUNDING_RECTANGLE: i32 = 30001;
    pub const PROCESS_ID: i32 = 30002;
    pub const CONTROL_TYPE: i32 = 30003;
    pub const NAME: i32 = 30005;
    pub const HAS_KEYBOARD_FOCUS: i32 = 30008;
    pub const IS_ENABLED: i32 = 30010;
    pub const AUTOMATION_ID: i32 = 30011;
    pub const HELP_TEXT: i32 = 30013;
    pub const IS_PASSWORD: i32 = 30019;
    pub const CLASS_NAME: i32 = 30012;
    /// ExpandCollapsePattern.ExpandCollapseState.
    pub const EXPAND_COLLAPSE_STATE: i32 = 30070;
    /// WindowPattern.IsModal.
    pub const WINDOW_IS_MODAL: i32 = 30077;
    /// SelectionItemPattern.IsSelected.
    pub const SELECTION_ITEM_IS_SELECTED: i32 = 30079;
    /// TogglePattern.ToggleState.
    pub const TOGGLE_STATE: i32 = 30086;
    /// Windows 10 1809 and later; added to the cache request when the
    /// system knows it (an older one refuses the id).
    pub const IS_DIALOG: i32 = 30174;
    /// UIA_AriaRolePropertyId: "heading", "navigation", "main", ... in browsers.
    pub const ARIA_ROLE: i32 = 30101;
    /// UIA_AriaPropertiesPropertyId: semicolon-delimited ARIA key=value pairs in browsers.
    pub const ARIA_PROPERTIES: i32 = 30102;

    pub const CACHED: [i32; 12] = [
        BOUNDING_RECTANGLE,
        PROCESS_ID,
        CONTROL_TYPE,
        NAME,
        HAS_KEYBOARD_FOCUS,
        IS_ENABLED,
        AUTOMATION_ID,
        HELP_TEXT,
        IS_PASSWORD,
        EXPAND_COLLAPSE_STATE,
        SELECTION_ITEM_IS_SELECTED,
        TOGGLE_STATE,
    ];

    /// Cached too, each only when the system accepts it: they tell a dialog
    /// (`uia::is_dialog`), or ARIA semantics/states in browsers.
    pub const DIALOG: [i32; 5] = [CLASS_NAME, WINDOW_IS_MODAL, IS_DIALOG, ARIA_ROLE, ARIA_PROPERTIES];
}

/// UIA ToggleState enum values (`UIA_ToggleToggleStatePropertyId`).
pub mod toggle_state {
    pub const OFF: i32 = 0;
    pub const ON: i32 = 1;
    pub const INDETERMINATE: i32 = 2;
}

/// UIA ExpandCollapseState enum values (`UIA_ExpandCollapseExpandCollapseStatePropertyId`).
pub mod expand_collapse_state {
    pub const COLLAPSED: i32 = 0;
    pub const EXPANDED: i32 = 1;
    pub const PARTIALLY_EXPANDED: i32 = 2;
    pub const LEAF_NODE: i32 = 3;
}

/// Whether a cached UIA ToggleState maps to the `checked` query state.
pub fn is_checked(state: Option<i32>) -> bool {
    state == Some(toggle_state::ON)
}

/// Whether a cached UIA ExpandCollapseState maps to the `expanded` query state.
pub fn is_expanded(state: Option<i32>) -> bool {
    matches!(
        state,
        Some(expand_collapse_state::EXPANDED | expand_collapse_state::PARTIALLY_EXPANDED)
    )
}

/// ARIA control states and heading level parsed from UIA's `AriaProperties` property (`30102`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AriaStates {
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    pub level: Option<u8>,
}

/// Parse semicolon-delimited UIA `AriaProperties` (`key=value`, `\;` escaped)
/// for `checked`, `selected`, `expanded` state fallbacks and `level` on headings.
pub fn parse_aria_properties(props: &str) -> AriaStates {
    let mut out = AriaStates::default();
    if props.trim().is_empty() {
        return out;
    }
    let mut handle = |entry: &str| {
        let Some((raw_k, raw_v)) = entry.split_once('=') else {
            return;
        };
        let key = raw_k.trim().to_ascii_lowercase();
        let key = key.strip_prefix("aria-").unwrap_or(&key);
        let val = raw_v.trim().to_ascii_lowercase();
        let truthy = val == "true";
        match key {
            "checked" => out.checked = Some(truthy),
            "selected" => out.selected = Some(truthy),
            "expanded" => out.expanded = Some(truthy),
            "level" => out.level = val.parse::<u8>().ok().filter(|&n| n >= 1),
            _ => {}
        }
    };
    let mut start = 0;
    let mut escaped = false;
    for (i, &b) in props.as_bytes().iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if b == b'\\' {
            escaped = true;
        } else if b == b';' {
            handle(&props[start..i]);
            start = i + 1;
        }
    }
    if start <= props.len() {
        handle(&props[start..]);
    }
    out
}

/// UIA ToggleState enum values (`UIA_ToggleToggleStatePropertyId`).
pub mod toggle_state {
    pub const OFF: i32 = 0;
    pub const ON: i32 = 1;
    pub const INDETERMINATE: i32 = 2;
}

/// UIA ExpandCollapseState enum values (`UIA_ExpandCollapseExpandCollapseStatePropertyId`).
pub mod expand_collapse_state {
    pub const COLLAPSED: i32 = 0;
    pub const EXPANDED: i32 = 1;
    pub const PARTIALLY_EXPANDED: i32 = 2;
    pub const LEAF_NODE: i32 = 3;
}

/// Whether a cached UIA ToggleState maps to the `checked` query state.
pub fn is_checked(state: Option<i32>) -> bool {
    state == Some(toggle_state::ON)
}

/// Whether a cached UIA ExpandCollapseState maps to the `expanded` query state.
pub fn is_expanded(state: Option<i32>) -> bool {
    matches!(
        state,
        Some(expand_collapse_state::EXPANDED | expand_collapse_state::PARTIALLY_EXPANDED)
    )
}

/// The window class of a classic Win32 dialog box (MessageBox, the common
/// dialogs, DialogBox).
pub const DIALOG_CLASS: &str = "#32770";

/// A dialog or alert: UIA's IsDialog (set by apps and browsers for
/// role="dialog" and role="alertdialog"), a modal window (WindowPattern
/// IsModal), or a classic Win32 dialog box window. Its name and text are the
/// `dialog` of every element in it.
pub fn is_dialog(e: &UiaElement) -> bool {
    e.is_dialog || e.is_modal || (e.control_type == control::WINDOW && e.class_name == DIALOG_CLASS)
}

/// Longest field value put in an element table.
pub const MAX_VALUE_CHARS: usize = 200;

/// Is the value of this element read for the table? Text fields and combo
/// boxes only, never a password field, never anything under one.
pub fn reads_value(control_type: i32, is_password: bool, under_password: bool) -> bool {
    !is_password && !under_password && matches!(control_type, control::EDIT | control::COMBO_BOX)
}

/// A field value as the table holds it: at most MAX_VALUE_CHARS characters.
pub fn clip_value(v: &str) -> String {
    v.chars().take(MAX_VALUE_CHARS).collect()
}

/// The control patterns an element supports, asked at act time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Patterns {
    pub invoke: bool,
    pub toggle: bool,
    pub selection_item: bool,
    pub expand_collapse: bool,
    pub value: bool,
    /// LegacyIAccessiblePattern: classic Win32 controls that offer none of
    /// the patterns above still have a default action (from public #75).
    pub default_action: bool,
}

/// The UIA properties the backend caches for each element.
#[derive(Debug, Clone, Default)]
pub struct UiaElement {
    /// Index of the live IUIAutomationElement in the backend's store.
    pub handle: usize,
    pub patterns: Patterns,
    pub control_type: i32,
    pub name: String,
    pub automation_id: String,
    pub help_text: String,
    /// ValuePattern.Value; never read for password fields.
    pub value: Option<String>,
    pub is_enabled: bool,
    /// UIA_HasKeyboardFocusPropertyId.
    pub has_keyboard_focus: bool,
    /// UIA_ToggleToggleStatePropertyId (ToggleState_*), None when unsupported.
    pub toggle_state: Option<i32>,
    /// UIA_SelectionItemIsSelectedPropertyId.
    pub is_selected: bool,
    /// UIA_ExpandCollapseExpandCollapseStatePropertyId (ExpandCollapseState_*), None when unsupported.
    pub expand_collapse_state: Option<i32>,
    /// UIA_IsPasswordPropertyId.
    pub is_password: bool,
    pub process_id: u32,
    /// BoundingRectangle mapped to frame pixels by the backend.
    pub rect: [i64; 4],
    /// UIA_ClassNamePropertyId.
    pub class_name: String,
    /// UIA_IsDialogPropertyId.
    pub is_dialog: bool,
    /// UIA_WindowIsModalPropertyId.
    pub is_modal: bool,
    /// UIA AriaRole ("heading", "navigation", ...), empty when absent.
    pub aria_role: String,
    /// UIA AriaProperties ("checked=true;selected=true;expanded=true"), empty when absent.
    pub aria_properties: String,
    pub children: Vec<UiaElement>,
}

fn non_empty(s: &str) -> Option<String> {
    (!s.trim().is_empty()).then(|| s.to_string())
}

/// Format a heading's display title with its ARIA level (`[h2] Title`) so
/// heading hierarchy appears in `query_ui outline` and filtered results while
/// keeping the protocol role `"heading"`.
pub fn heading_title(name: &str, level: Option<u8>) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    match level {
        Some(n) if n >= 1 => Some(format!("[h{n}] {trimmed}")),
        _ => Some(name.to_string()),
    }
}

/// Short-lived per-turn UIA tree cache TTL: repeated `query_ui` calls within
/// one turn reuse the materialized tree instead of calling `BuildCache` again.
pub const TREE_CACHE_TTL: Duration = Duration::from_secs(2);
const MAX_TREE_CACHE_ENTRIES: usize = 4;

/// Shared monotonic invalidation counter bumped by Windows input and UIA
/// actions so `WinAx` drops any cached tree as soon as the app is acted on.
#[derive(Debug, Clone, Default)]
pub struct InvalidationCounter(Arc<AtomicU64>);

impl InvalidationCounter {
    pub fn new() -> Self {
        Self(Arc::new(AtomicU64::new(0)))
    }

    pub fn bump(&self) {
        self.0.fetch_add(1, Ordering::Release);
    }

    pub fn load(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
}

fn f64_key(v: f64) -> u64 {
    if v == 0.0 { 0.0f64.to_bits() } else { v.to_bits() }
}

/// Cache key for a filtered `WinAx` tree read: target, capture mapping, and
/// only the `TreeOptions` flags that change what `read_node` materializes
/// (never the per-call `deadline`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TreeCacheKey {
    pub target: TargetBinding,
    pub region_bits: [u64; 4],
    pub frame: [u32; 2],
    pub read_values: bool,
    pub max_depth: usize,
    pub outline: bool,
    pub only_visible: bool,
}

impl TreeCacheKey {
    pub fn new(
        target: TargetBinding,
        region: [f64; 4],
        frame: [u32; 2],
        opts: TreeOptions,
        max_depth_cap: usize,
    ) -> Self {
        TreeCacheKey {
            target,
            region_bits: region.map(f64_key),
            frame,
            read_values: opts.read_values,
            max_depth: if opts.outline {
                max_depth_cap
            } else {
                opts.max_depth.min(max_depth_cap)
            },
            outline: opts.outline,
            only_visible: !opts.outline && opts.only_visible,
        }
    }
}

/// Whether `nodes` contains at least one non-chrome, non-secure client node
/// (not just window chrome). Keeping empty/chrome-only trees out of the cache
/// preserves the session's lazy-tree retry for Chromium/Electron apps.
pub fn has_client_content(nodes: &[AxNode]) -> bool {
    fn walk(n: &AxNode) -> bool {
        if n.secure || n.chrome {
            return false;
        }
        if n.role != "window" {
            return true;
        }
        n.children.iter().any(walk)
    }
    nodes.iter().any(walk)
}

/// Only complete (non-timed-out) reads with real client content are cached.
pub fn is_cacheable(read: &TreeRead) -> bool {
    !read.timed_out && has_client_content(&read.nodes)
}

struct CachedTree {
    key: TreeCacheKey,
    read: TreeRead,
    stored_at: Instant,
}

/// Short-lived, epoch- and window-title-guarded cache of materialized `TreeRead`
/// values for filtered `query_ui` reads (`save_live == false` only).
pub struct TreeCache {
    ttl: Duration,
    epoch: (u64, u64),
    windows: Vec<(isize, String)>,
    entries: Vec<CachedTree>,
}

impl Default for TreeCache {
    fn default() -> Self {
        Self::new(TREE_CACHE_TTL)
    }
}

impl TreeCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            epoch: (0, 0),
            windows: Vec::new(),
            entries: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn prune_expired(&mut self, now: Instant) {
        let ttl = self.ttl;
        self.entries
            .retain(|e| now.checked_duration_since(e.stored_at).is_some_and(|age| age <= ttl));
    }

    pub fn get(
        &mut self,
        key: &TreeCacheKey,
        epoch: (u64, u64),
        windows: &[(isize, String)],
        now: Instant,
    ) -> Option<TreeRead> {
        if self.epoch != epoch || self.windows != windows {
            self.entries.clear();
            return None;
        }
        self.prune_expired(now);
        self.entries.iter().find(|e| &e.key == key).map(|e| e.read.clone())
    }

    pub fn insert(
        &mut self,
        key: TreeCacheKey,
        epoch: (u64, u64),
        windows: Vec<(isize, String)>,
        read: TreeRead,
        now: Instant,
    ) {
        if !is_cacheable(&read) {
            return;
        }
        if self.epoch != epoch || self.windows != windows {
            self.entries.clear();
            self.epoch = epoch;
            self.windows = windows;
        }
        self.prune_expired(now);
        self.entries.retain(|e| e.key != key);
        if self.entries.len() >= MAX_TREE_CACHE_ENTRIES {
            self.entries.remove(0);
        }
        self.entries.push(CachedTree {
            key,
            read,
            stored_at: now,
        });
    }
}

/// Minimum post-BuildCache walk allowance so a slow synchronous BuildCache
/// cannot cause `read_node` to abort at depth 0 with zero content.
pub const POST_BUILD_CACHE_WALK_FLOOR: Duration = Duration::from_millis(250);

/// Effective deadline for walking the already-materialized UIA cache.
pub fn walk_deadline_after_build(materialize_deadline: Option<Instant>, after_build: Instant) -> Option<Instant> {
    materialize_deadline.map(|md| md.max(after_build + POST_BUILD_CACHE_WALK_FLOOR))
}

pub fn is_chrome_container_props(control_type: i32, automation_id: &str) -> bool {
    control_type == control::TITLE_BAR
        || automation_id.eq_ignore_ascii_case("TitleBar")
        || automation_id.eq_ignore_ascii_case("SystemMenuBar")
}

fn is_chrome_container(e: &UiaElement) -> bool {
    is_chrome_container_props(e.control_type, &e.automation_id)
}

/// Whether an outline walk can skip a node and its entire subtree before
/// allocating its remaining cached strings.
pub fn outline_skip_node(
    control_type: i32,
    aria_role: &str,
    automation_id: &str,
    is_dialog: bool,
    under_dialog: bool,
) -> bool {
    if is_chrome_container_props(control_type, automation_id) {
        return true;
    }
    if is_dialog || semantic_role(aria_role).is_some() {
        return false;
    }
    use control::*;
    matches!(
        control_type,
        IMAGE | SEPARATOR | SCROLL_BAR | THUMB | PROGRESS_BAR | TOOL_TIP
    ) || (control_type == TEXT && !under_dialog)
}

/// Whether an outline walk can keep an atomic control node (for descendant
/// counts) without descending into its internal children.
pub fn outline_skip_children(control_type: i32, aria_role: &str, is_dialog: bool, under_dialog: bool) -> bool {
    if is_dialog || under_dialog || semantic_role(aria_role).is_some() {
        return false;
    }
    use control::*;
    matches!(
        control_type,
        BUTTON | SPLIT_BUTTON | CHECK_BOX | RADIO_BUTTON | TAB_ITEM | MENU_ITEM | SLIDER | SPINNER | EDIT | COMBO_BOX
    )
}

/// Whether an element in an outline walk is an unnamed wrapper group whose
/// children should be promoted directly to its parent.
pub fn is_unnamed_outline_wrapper(e: &UiaElement, under_dialog: bool) -> bool {
    if under_dialog || is_dialog(e) || e.is_password {
        return false;
    }
    let effective_role = semantic_role(&e.aria_role).unwrap_or_else(|| role(e.control_type));
    effective_role == "group" && e.name.trim().is_empty() && e.help_text.trim().is_empty()
}

/// True when `rect` (`[x, y, w, h]`) has positive size and does not intersect
/// `region` (`[x, y, w, h]`). Zero/negative-sized rects return false so
/// unreported container bounds are never pruned.
pub fn is_strictly_offscreen(rect: [i64; 4], region: [f64; 4]) -> bool {
    if rect[2] <= 0 || rect[3] <= 0 {
        return false;
    }
    let left = rect[0] as f64;
    let top = rect[1] as f64;
    let right = (rect[0] + rect[2]) as f64;
    let bottom = (rect[1] + rect[3]) as f64;
    right <= region[0] || left >= region[0] + region[2] || bottom <= region[1] || top >= region[1] + region[3]
}

/// Whether a normal `only_visible` filtered query can skip a strictly
/// offscreen leaf/decorative control. Never skips containers or dialogs.
pub fn visible_query_skip_offscreen(
    control_type: i32,
    rect: [i64; 4],
    region: [f64; 4],
    is_dialog: bool,
    under_dialog: bool,
) -> bool {
    if is_dialog || under_dialog || !is_strictly_offscreen(rect, region) {
        return false;
    }
    use control::*;
    matches!(
        control_type,
        TEXT | IMAGE
            | HYPERLINK
            | BUTTON
            | SPLIT_BUTTON
            | CHECK_BOX
            | RADIO_BUTTON
            | TAB_ITEM
            | MENU_ITEM
            | SLIDER
            | SPINNER
            | EDIT
            | COMBO_BOX
            | SEPARATOR
            | SCROLL_BAR
            | THUMB
            | PROGRESS_BAR
            | TOOL_TIP
    )
}

fn is_chrome_caption_button(e: &UiaElement) -> bool {
    e.control_type == control::BUTTON
        && matches!(
            e.automation_id.to_ascii_lowercase().as_str(),
            "minimize" | "maximize" | "restore"
        )
}

fn to_ax_with_chrome(
    e: &UiaElement,
    start_time: &dyn Fn(u32) -> Option<u64>,
    under_chrome: bool,
    caption_siblings: bool,
) -> AxNode {
    let container_chrome = under_chrome || is_chrome_container(e);
    // A caption Close button is chrome under a title-bar container or beside
    // Minimize/Maximize/Restore siblings (some frameworks expose the caption
    // buttons as direct window children); a lone client-area Close is not.
    let caption_close =
        caption_siblings && e.control_type == control::BUTTON && e.automation_id.eq_ignore_ascii_case("Close");
    let chrome = container_chrome || is_chrome_caption_button(e) || caption_close;
    let child_caption_siblings = e.children.iter().any(is_chrome_caption_button);
    let aria = parse_aria_properties(&e.aria_properties);
    let selected = !e.is_password && (e.is_selected || aria.selected == Some(true));
    let checked = !e.is_password
        && e.toggle_state
            .map_or(aria.checked == Some(true), |s| is_checked(Some(s)));
    let expanded = !e.is_password
        && match e.expand_collapse_state {
            None | Some(expand_collapse_state::LEAF_NODE) => aria.expanded == Some(true),
            some => is_expanded(some),
        };
    let effective_role = semantic_role(&e.aria_role).unwrap_or_else(|| role(e.control_type));
    let heading_level = (!e.is_password && effective_role == "heading")
        .then_some(aria.level)
        .flatten();
    let raw_title = non_empty(&e.name);
    let title = match (&raw_title, heading_level) {
        (Some(_), Some(_)) => heading_title(&e.name, heading_level),
        _ => raw_title.clone(),
    };
    let label = non_empty(&e.help_text).or_else(|| heading_level.and(raw_title));
    AxNode {
        role: effective_role.to_string(),
        title,
        label,
        placeholder: None,
        id: non_empty(&e.automation_id),
        value: if e.is_password { None } else { e.value.clone() },
        enabled: e.is_enabled,
        focused: !e.is_password && e.has_keyboard_focus,
<<<<<<< HEAD
        selected: !e.is_password && e.is_selected,
        checked: !e.is_password && is_checked(e.toggle_state),
        expanded: !e.is_password && is_expanded(e.expand_collapse_state),
=======
        selected,
        checked,
        expanded,
>>>>>>> 2af5e83112f1fa51cd30442abc3a75f30482facd
        secure: e.is_password,
        owner: start_time(e.process_id).map(|start_time| TargetBinding {
            pid: e.process_id,
            start_time,
        }),
        rect: e.rect,
        dialog: !e.is_password && is_dialog(e),
        chrome,
        children: if e.is_password {
            Vec::new()
        } else {
            e.children
                .iter()
                .map(|c| to_ax_with_chrome(c, start_time, container_chrome, child_caption_siblings))
                .collect()
        },
    }
}

/// `start_time` answers the start time of a pid (GetProcessTimes), so each
/// node carries the app instance it belongs to and the core can drop nodes
/// of any other process.
pub fn to_ax(e: &UiaElement, start_time: &dyn Fn(u32) -> Option<u64>) -> AxNode {
    to_ax_with_chrome(e, start_time, false, false)
}

/// A BoundingRectangle (`[left, top, width, height]` in screen pixels) to
/// pixels of the frame that shows `region` (global points; on Windows the
/// client is per-monitor DPI aware, so points are physical pixels) at `frame`.
pub fn frame_rect(screen: [f64; 4], region: [f64; 4], frame: [u32; 2]) -> [i64; 4] {
    let sx = frame[0] as f64 / region[2];
    let sy = frame[1] as f64 / region[3];
    [
        ((screen[0] - region[0]) * sx).round() as i64,
        ((screen[1] - region[1]) * sy).round() as i64,
        (screen[2] * sx).round() as i64,
        (screen[3] * sy).round() as i64,
    ]
}

/// The live element the session picked from the table: walked with the same
/// rules as the table (other processes and password subtrees skipped), same
/// role and names, rect within a pixel. None when it is gone.
pub fn locate<'a>(
    roots: &'a [UiaElement],
    el: &AxElement,
    start_time: &dyn Fn(u32) -> Option<u64>,
    target: TargetBinding,
) -> Option<&'a UiaElement> {
    fn walk<'a>(
        e: &'a UiaElement,
        el: &AxElement,
        start_time: &dyn Fn(u32) -> Option<u64>,
        target: TargetBinding,
    ) -> Option<&'a UiaElement> {
        if e.is_password || start_time(e.process_id) != Some(target.start_time) || e.process_id != target.pid {
            return None;
        }
        let n = to_ax(
            &UiaElement {
                children: Vec::new(),
                ..e.clone()
            },
            start_time,
        );
        let close = |a: i64, b: i64| (a - b).abs() <= 1;
        if n.role == el.role
            && (n.title.as_ref(), n.label.as_ref(), n.id.as_ref())
                == (el.title.as_ref(), el.label.as_ref(), el.id.as_ref())
            && close(n.rect[0], el.x)
            && close(n.rect[1], el.y)
            && close(n.rect[2], el.w)
            && close(n.rect[3], el.h)
        {
            return Some(e);
        }
        e.children.iter().find_map(|c| walk(c, el, start_time, target))
    }
    roots.iter().find_map(|r| walk(r, el, start_time, target))
}

/// What the backend does through UI Automation for one action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiaAct {
    Invoke,
    Toggle,
    Select,
    Expand,
    /// LegacyIAccessiblePattern.DoDefaultAction: the last press fallback.
    DefaultAction,
    Focus,
    /// ValuePattern.SetValue with the whole new value.
    SetValue(String),
}

impl UiaAct {
    /// `observed.via` for the result.
    pub fn via(&self) -> &'static str {
        match self {
            UiaAct::Invoke | UiaAct::Toggle | UiaAct::Select | UiaAct::Expand | UiaAct::DefaultAction => "ax-press",
            UiaAct::Focus => "ax-focus",
            UiaAct::SetValue(_) => "ax-value",
        }
    }
}

/// Pick the pattern for an action, without the pointer. `current` is the
/// field's ValuePattern.Value read just before (never for a password field);
/// typed text is appended to it. `background` is the session mode: in
/// Background mode the client must not steal foreground focus (#747), so
/// actions whose whole point is focusing are refused with a recoverable
/// `background_focus` error the planner can work around (invoke by
/// coordinate, or switch modes). Invoke/SetValue still run: refusing
/// them would break background element work entirely, and whether the
/// target window incidentally activates is the app's doing, reported
/// honestly in the issue thread for the maintainer's call.
pub fn plan_act(e: &UiaElement, action: &AxAction, current: Option<&str>, background: bool) -> Result<UiaAct, String> {
    if e.is_password {
        return Err("bad_command: secure text fields are never read or typed by element".into());
    }
    if background {
        let wants_focus = match action {
            AxAction::Focus => true,
            // Press on a field plans to Focus (below): same refusal.
            AxAction::Press => matches!(role(e.control_type), "field" | "combobox" | "document"),
            AxAction::Insert(_) => false,
        };
        if wants_focus {
            return Err("background_focus: focusing would steal the foreground in Background mode; use coordinates or Drive mode".into());
        }
    }
    let p = e.patterns;
    let field = matches!(role(e.control_type), "field" | "combobox" | "document");
    Ok(match action {
        AxAction::Focus => UiaAct::Focus,
        AxAction::Press if p.invoke => UiaAct::Invoke,
        AxAction::Press if p.toggle => UiaAct::Toggle,
        AxAction::Press if p.selection_item => UiaAct::Select,
        AxAction::Press if p.expand_collapse => UiaAct::Expand,
        // "press #N" on a text field focuses it (the planner prompt says so).
        AxAction::Press if field => UiaAct::Focus,
        // Only when no modern pattern is there: one action, chosen here, never a try-and-fall-through.
        AxAction::Press if p.default_action => UiaAct::DefaultAction,
        AxAction::Press => return Err("bad_command: element has no press action".into()),
        AxAction::Insert(text) if p.value => {
            let current = current.ok_or("bad_command: could not read the current field value")?;
            UiaAct::SetValue(format!("{current}{text}"))
        }
        AxAction::Insert(_) => return Err("bad_command: element takes no text".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::privacy::element_table;

    #[test]
    fn a_document_is_not_a_text_field() {
        // The brain treats "field" as a text field that keeps focus; a
        // Document is a whole web page or document.
        assert_eq!(role(control::DOCUMENT), "document");
        assert_eq!(role(control::EDIT), "field");
    }

    #[test]
    fn maps_controls_and_never_lists_password_fields_or_other_processes() {
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let el = |control_type, name: &str, pid, rect| UiaElement {
            control_type,
            name: name.into(),
            is_enabled: true,
            process_id: pid,
            rect,
            ..Default::default()
        };
        let mut pw = el(control::EDIT, "Password", 10, [0, 40, 100, 20]);
        pw.is_password = true;
        pw.value = Some("hunter2".into());
        let mut window = el(control::WINDOW, "Sign in", 10, [0, 0, 400, 300]);
        window.children = vec![
            el(control::EDIT, "User", 10, [0, 10, 100, 20]),
            pw,
            el(control::BUTTON, "OK", 10, [0, 80, 50, 20]),
            el(control::BUTTON, "Injected", 11, [0, 120, 50, 20]),
        ];
        let start = |pid: u32| Some(if pid == 10 { 99 } else { 1 });
        let node = to_ax(&window, &start);
        assert_eq!(node.children[1].value, None);
        let (table, _) = element_table(&[node], me, [400, 300]);
        let names: Vec<_> = table
            .iter()
            .map(|e| (e.role.as_str(), e.title.clone().unwrap()))
            .collect();
        assert_eq!(names, vec![("field", "User".to_string()), ("button", "OK".to_string())]);
        assert_eq!(role(control::SPLIT_BUTTON), "button");
        assert_eq!(role(12345), "group");
    }

    #[test]
    fn a_button_in_a_dialog_carries_its_text() {
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let start = |pid: u32| (pid == 10).then_some(99);
        let el = |control_type, name: &str, rect| UiaElement {
            control_type,
            name: name.into(),
            is_enabled: true,
            process_id: 10,
            rect,
            ..Default::default()
        };
        type Mark = fn(&mut UiaElement);
        let dialogs: [(&str, Mark); 4] = [
            ("IsDialog", |d| d.is_dialog = true),
            ("modal window", |d| d.is_modal = true),
            ("Win32 dialog box", |d| d.class_name = DIALOG_CLASS.into()),
            ("pane with IsDialog (a web dialog)", |d| {
                d.control_type = 50033; // Pane
                d.is_dialog = true;
            }),
        ];
        for (what, mark) in dialogs {
            let mut d = el(control::WINDOW, "Delete report?", [50, 50, 300, 200]);
            mark(&mut d);
            d.children = vec![
                el(control::TEXT, "This cannot be undone.", [60, 60, 200, 20]),
                el(control::BUTTON, "OK", [60, 150, 50, 20]),
            ];
            let mut main = el(control::WINDOW, "Reports", [0, 0, 400, 300]);
            main.children = vec![el(control::BUTTON, "New", [10, 10, 50, 20]), d];
            let (table, _) = element_table(&[to_ax(&main, &start)], me, [400, 300]);
            let dialog = |t: &str| {
                table
                    .iter()
                    .find(|e| e.title.as_deref() == Some(t))
                    .unwrap()
                    .dialog
                    .clone()
            };
            assert_eq!(
                dialog("OK").as_deref(),
                Some("Delete report? This cannot be undone."),
                "{what}"
            );
            assert_eq!(dialog("New"), None, "{what}: outside the dialog");
        }
        // An ordinary window, and a pane that only has the dialog class name, are not dialogs.
        let mut pane = el(50033, "x", [0, 0, 1, 1]);
        pane.class_name = DIALOG_CLASS.into();
        assert!(!is_dialog(&el(control::WINDOW, "Reports", [0, 0, 1, 1])) && !is_dialog(&pane));
    }

    #[test]
    fn rects_map_into_the_frame() {
        // A 2560-wide region shown in a 1280-wide frame, offset by its origin.
        assert_eq!(
            frame_rect([300.0, 200.0, 100.0, 40.0], [100.0, 100.0, 2560.0, 1600.0], [1280, 800]),
            [100, 50, 50, 20]
        );
        assert_eq!(
            frame_rect([0.0, 0.0, 10.0, 10.0], [0.0, 0.0, 100.0, 100.0], [100, 100]),
            [0, 0, 10, 10]
        );
    }

    fn fixture() -> (UiaElement, TargetBinding) {
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let mut field = UiaElement {
            handle: 1,
            control_type: control::EDIT,
            name: "Name".into(),
            is_enabled: true,
            process_id: 10,
            rect: [10, 20, 200, 24],
            ..Default::default()
        };
        field.patterns.value = true;
        let mut button = UiaElement {
            handle: 2,
            control_type: control::BUTTON,
            name: "Press me".into(),
            is_enabled: true,
            process_id: 10,
            rect: [10, 100, 90, 30],
            ..Default::default()
        };
        button.patterns.invoke = true;
        let mut pw = UiaElement {
            handle: 3,
            control_type: control::EDIT,
            name: "Press me".into(),
            is_password: true,
            is_enabled: true,
            process_id: 10,
            rect: [10, 100, 90, 30],
            ..Default::default()
        };
        pw.patterns = Patterns {
            invoke: true,
            value: true,
            ..Default::default()
        };
        let window = UiaElement {
            handle: 0,
            control_type: control::WINDOW,
            name: "Fixture".into(),
            is_enabled: true,
            process_id: 10,
            rect: [0, 0, 400, 300],
            children: vec![pw, field, button],
            ..Default::default()
        };
        (window, me)
    }

    #[test]
    fn locate_finds_the_table_element_and_never_a_password_field() {
        let (window, me) = fixture();
        let start = |pid: u32| (pid == 10).then_some(99);
        let (table, _) = element_table(&[to_ax(&window, &start)], me, [400, 300]);
        let button = table.iter().find(|e| e.role == "button").unwrap();
        // The password field has the same name and rect; it is skipped, the button found.
        assert_eq!(
            locate(std::slice::from_ref(&window), button, &start, me)
                .unwrap()
                .handle,
            2
        );
        let mut moved = button.clone();
        moved.y += 5;
        assert!(locate(std::slice::from_ref(&window), &moved, &start, me).is_none());
        let reused = TargetBinding { pid: 10, start_time: 1 };
        assert!(
            locate(std::slice::from_ref(&window), button, &start, reused).is_none(),
            "pid reused"
        );
    }

    #[test]
    fn actions_pick_a_pattern_without_the_pointer() {
        let (window, _) = fixture();
        let [pw, field, button] = [&window.children[0], &window.children[1], &window.children[2]];
        assert_eq!(plan_act(button, &AxAction::Press, None, false).unwrap(), UiaAct::Invoke);
        assert_eq!(
            plan_act(button, &AxAction::Focus, None, false).unwrap().via(),
            "ax-focus"
        );
        assert!(plan_act(button, &AxAction::Insert("x".into()), None, false).is_err());
        assert_eq!(plan_act(field, &AxAction::Press, None, false).unwrap(), UiaAct::Focus);
        let insert = AxAction::Insert("lo".into());
        let set = plan_act(field, &insert, Some("hel"), false).unwrap();
        assert_eq!((set.via(), set), ("ax-value", UiaAct::SetValue("hello".into())));
        let empty = plan_act(field, &insert, Some(""), false).unwrap();
        assert_eq!(empty, UiaAct::SetValue("lo".into()));
        assert!(plan_act(field, &insert, None, false).is_err());
        assert!(plan_act(pw, &AxAction::Insert("secret".into()), None, false).is_err());
        assert!(plan_act(pw, &AxAction::Press, None, false).is_err());
        let mut check = UiaElement {
            control_type: control::CHECK_BOX,
            ..Default::default()
        };
        check.patterns.toggle = true;
        assert_eq!(plan_act(&check, &AxAction::Press, None, false).unwrap(), UiaAct::Toggle);
        let text = UiaElement {
            control_type: control::TEXT,
            ..Default::default()
        };
        assert!(plan_act(&text, &AxAction::Press, None, false).is_err());
    }

    #[test]
    fn default_action_is_the_last_press_fallback_and_never_for_passwords() {
        // A classic Win32 control with only LegacyIAccessible: pressable without the pointer.
        let mut legacy = UiaElement {
            control_type: control::BUTTON,
            ..Default::default()
        };
        legacy.patterns.default_action = true;
        let act = plan_act(&legacy, &AxAction::Press, None, false).unwrap();
        assert_eq!((act.via(), act), ("ax-press", UiaAct::DefaultAction));
        // A modern pattern always wins; a text field is still focused, not "pressed".
        legacy.patterns.invoke = true;
        assert_eq!(
            plan_act(&legacy, &AxAction::Press, None, false).unwrap(),
            UiaAct::Invoke
        );
        let mut field = UiaElement {
            control_type: control::EDIT,
            ..Default::default()
        };
        field.patterns.default_action = true;
        assert_eq!(plan_act(&field, &AxAction::Press, None, false).unwrap(), UiaAct::Focus);
        // Never on a password field, and never for typing.
        let mut pw = UiaElement {
            control_type: control::EDIT,
            is_password: true,
            ..Default::default()
        };
        pw.patterns.default_action = true;
        assert!(plan_act(&pw, &AxAction::Press, None, false).is_err());
        let mut other = UiaElement {
            control_type: control::BUTTON,
            ..Default::default()
        };
        other.patterns.default_action = true;
        assert!(plan_act(&other, &AxAction::Insert("x".into()), None, false).is_err());
    }

    #[test]
    fn values_are_read_for_plain_fields_only() {
        assert!(reads_value(control::EDIT, false, false));
        assert!(!reads_value(control::EDIT, true, false), "password field");
        assert!(!reads_value(control::EDIT, false, true), "under a password field");
        assert!(!reads_value(control::BUTTON, false, false));
        assert!(!reads_value(control::DOCUMENT, false, false), "documents can be huge");
        assert_eq!(clip_value(&"x".repeat(500)).len(), MAX_VALUE_CHARS);
        assert!(
            !property::CACHED.contains(&30045) && !property::DIALOG.contains(&30045),
            "the value is never in the cache request"
        );
    }
    #[test]
    fn background_refuses_focus_stealing_actions() {
        // #747: in Background mode, Focus and Press-on-a-field (which plans
        // to Focus) would steal the foreground window. Refuse recoverably.
        let button = UiaElement {
            control_type: control::BUTTON,
            patterns: Patterns {
                invoke: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let field = UiaElement {
            control_type: control::EDIT,
            patterns: Patterns {
                value: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let err = plan_act(&button, &AxAction::Focus, None, true).unwrap_err();
        assert!(err.starts_with("background_focus"), "{err}");
        let err = plan_act(&field, &AxAction::Press, None, true).unwrap_err();
        assert!(err.starts_with("background_focus"), "{err}");
        // Invoke and SetValue still run in Background.
        assert_eq!(plan_act(&button, &AxAction::Press, None, true).unwrap(), UiaAct::Invoke);
        assert!(matches!(
            plan_act(&field, &AxAction::Insert("x".into()), Some(""), true).unwrap(),
            UiaAct::SetValue(_)
        ));
        // Drive mode (background=false) keeps Focus.
        assert_eq!(plan_act(&button, &AxAction::Focus, None, false).unwrap(), UiaAct::Focus);
    }

    #[test]
    fn title_bar_subtree_is_marked_chrome_while_client_close_is_not() {
        let start = |pid: u32| (pid == 10).then_some(99);
        let el = |control_type, name: &str, automation_id: &str| UiaElement {
            control_type,
            name: name.into(),
            automation_id: automation_id.into(),
            is_enabled: true,
            process_id: 10,
            rect: [10, 10, 30, 20],
            ..Default::default()
        };
        let mut sys_menu = el(50010, "SystemBar", "SystemMenuBar");
        sys_menu.children = vec![el(control::MENU_ITEM, "System (localized)", "")];
        let mut title_bar = el(control::TITLE_BAR, "", "TitleBar");
        title_bar.children = vec![
            sys_menu,
            el(control::BUTTON, "Minimize (localized)", "Minimize"),
            el(control::BUTTON, "Maximize (localized)", "Maximize"),
            el(control::BUTTON, "Close (localized)", "Close"),
        ];
        let mut window = el(control::WINDOW, "Canvas", "");
        window.children = vec![title_bar, el(control::BUTTON, "Close", "ClientClose")];
        let node = to_ax(&window, &start);
        assert!(!node.chrome);
        let tb = &node.children[0];
        assert!(tb.chrome);
        assert!(tb.children[0].chrome && tb.children[0].children[0].chrome);
        assert!(tb.children[1].chrome && tb.children[2].chrome && tb.children[3].chrome);
        assert!(!node.children[1].chrome, "client-area Close button is not chrome");

        // Caption buttons as direct window children, no title-bar container.
        let mut bare = el(control::WINDOW, "Canvas", "");
        bare.children = vec![
            el(control::BUTTON, "Minimize (localized)", "Minimize"),
            el(control::BUTTON, "Close (localized)", "Close"),
        ];
        let node = to_ax(&bare, &start);
        assert!(node.children[0].chrome && node.children[1].chrome);
    }

    #[test]
    fn maps_grid_treegrid_listbox_and_table_controls() {
        assert_eq!(semantic_role("grid"), Some("table"));
        assert_eq!(semantic_role("treegrid"), Some("table"));
        assert_eq!(semantic_role("listbox"), Some("list"));
        assert_eq!(semantic_role("table"), Some("table"));
        assert_eq!(semantic_role("list"), Some("list"));
        assert_eq!(role(control::DATA_GRID), "table");
        assert_eq!(role(control::TABLE), "table");
        assert_eq!(role(control::LIST), "list");
        assert_eq!(role(control::COMBO_BOX), "combobox");
        assert_eq!(role(control::TREE), "group");
    }

    #[test]
    fn outline_and_offscreen_pruning_helpers() {
        assert!(outline_skip_node(control::TITLE_BAR, "", "", false, false));
        assert!(outline_skip_node(control::PANE, "", "TitleBar", false, false));
        assert!(outline_skip_node(control::PANE, "", "SystemMenuBar", false, false));
        assert!(outline_skip_node(control::TEXT, "", "", false, false));
        assert!(!outline_skip_node(control::TEXT, "", "", false, true));
        assert!(!outline_skip_node(control::TEXT, "heading", "", false, false));
        assert!(outline_skip_node(control::IMAGE, "", "", false, false));
        assert!(outline_skip_node(control::SCROLL_BAR, "", "", false, false));
        assert!(!outline_skip_node(control::GROUP, "", "", true, false));

        assert!(outline_skip_children(control::BUTTON, "", false, false));
        assert!(outline_skip_children(control::EDIT, "", false, false));
        assert!(!outline_skip_children(control::HYPERLINK, "", false, false));
        assert!(!outline_skip_children(control::GROUP, "", false, false));
        assert!(!outline_skip_children(control::DOCUMENT, "", false, false));
        assert!(!outline_skip_children(control::BUTTON, "", true, false));
        assert!(!outline_skip_children(control::BUTTON, "", false, true));

        let unnamed_group = UiaElement {
            control_type: control::GROUP,
            ..Default::default()
        };
        let unnamed_pane = UiaElement {
            control_type: control::PANE,
            ..Default::default()
        };
        let named_group = UiaElement {
            control_type: control::GROUP,
            name: "Sidebar".into(),
            ..Default::default()
        };
        let semantic_main = UiaElement {
            control_type: control::GROUP,
            aria_role: "main".into(),
            ..Default::default()
        };
        let semantic_nav = UiaElement {
            control_type: control::GROUP,
            aria_role: "navigation".into(),
            ..Default::default()
        };
        let dialog_group = UiaElement {
            control_type: control::GROUP,
            is_dialog: true,
            ..Default::default()
        };
        assert!(is_unnamed_outline_wrapper(&unnamed_group, false));
        assert!(is_unnamed_outline_wrapper(&unnamed_pane, false));
        assert!(!is_unnamed_outline_wrapper(&unnamed_group, true));
        assert!(!is_unnamed_outline_wrapper(&named_group, false));
        assert!(!is_unnamed_outline_wrapper(&semantic_main, false));
        assert!(!is_unnamed_outline_wrapper(&semantic_nav, false));
        assert!(!is_unnamed_outline_wrapper(&dialog_group, false));

        let region = [0.0, 0.0, 1280.0, 800.0];
        assert!(visible_query_skip_offscreen(
            control::BUTTON,
            [10, 900, 80, 24],
            region,
            false,
            false
        ));
        assert!(!visible_query_skip_offscreen(
            control::BUTTON,
            [10, 790, 80, 24],
            region,
            false,
            false
        ));
        assert!(!visible_query_skip_offscreen(
            control::BUTTON,
            [10, 900, 0, 0],
            region,
            false,
            false
        ));
        assert!(!visible_query_skip_offscreen(
            control::GROUP,
            [10, 900, 200, 200],
            region,
            false,
            false
        ));
        assert!(!visible_query_skip_offscreen(
            control::DOCUMENT,
            [10, 900, 200, 200],
            region,
            false,
            false
        ));
        assert!(!visible_query_skip_offscreen(
            control::PANE,
            [10, 900, 200, 200],
            region,
            false,
            false
        ));
        assert!(!visible_query_skip_offscreen(
            control::BUTTON,
            [10, 900, 80, 24],
            region,
            true,
            false
        ));
    }

    #[test]
    fn walk_deadline_after_build_enforces_floor_and_preserves_headroom() {
        let now = Instant::now();
        let expired = now - Duration::from_millis(500);
        assert_eq!(
            walk_deadline_after_build(Some(expired), now),
            Some(now + POST_BUILD_CACHE_WALK_FLOOR)
        );
        let generous = now + Duration::from_secs(2);
        assert_eq!(walk_deadline_after_build(Some(generous), now), Some(generous));
        assert_eq!(walk_deadline_after_build(None, now), None);
    }

    #[test]
    fn maps_uia_states_to_ax_node_and_query_matches() {
        use freefall_client_core::protocol::AxQuery;
        use freefall_client_core::query::run_query;

        assert!(property::CACHED.contains(&property::HAS_KEYBOARD_FOCUS));
        assert!(property::CACHED.contains(&property::TOGGLE_STATE));
        assert!(property::CACHED.contains(&property::SELECTION_ITEM_IS_SELECTED));
        assert!(property::CACHED.contains(&property::EXPAND_COLLAPSE_STATE));
        assert!(!property::CACHED.contains(&30045));

        assert!(!is_checked(None));
        assert!(!is_checked(Some(toggle_state::OFF)));
        assert!(is_checked(Some(toggle_state::ON)));
        assert!(!is_checked(Some(toggle_state::INDETERMINATE)));

        assert!(!is_expanded(None));
        assert!(!is_expanded(Some(expand_collapse_state::COLLAPSED)));
        assert!(is_expanded(Some(expand_collapse_state::EXPANDED)));
        assert!(is_expanded(Some(expand_collapse_state::PARTIALLY_EXPANDED)));
        assert!(!is_expanded(Some(expand_collapse_state::LEAF_NODE)));

        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let start = |pid: u32| (pid == 10).then_some(99);
        let el = |control_type, name: &str, y: i64| UiaElement {
            control_type,
            name: name.into(),
            is_enabled: true,
            process_id: 10,
            rect: [10, y, 160, 24],
            ..Default::default()
        };

        let mut cb_checked = el(control::CHECK_BOX, "Newsletter", 10);
        cb_checked.toggle_state = Some(toggle_state::ON);
        cb_checked.has_keyboard_focus = true;

        let mut cb_unchecked = el(control::CHECK_BOX, "Terms", 40);
        cb_unchecked.toggle_state = Some(toggle_state::OFF);

        let mut cb_mixed = el(control::CHECK_BOX, "Mixed", 70);
        cb_mixed.toggle_state = Some(toggle_state::INDETERMINATE);

        let mut toggle_btn = el(control::BUTTON, "Bold", 100);
        toggle_btn.toggle_state = Some(toggle_state::ON);

        let mut radio_selected = el(control::RADIO_BUTTON, "Pro", 130);
        radio_selected.is_selected = true;

        let radio_unselected = el(control::RADIO_BUTTON, "Free", 160);

        let mut combo_open = el(control::COMBO_BOX, "Country", 190);
        combo_open.expand_collapse_state = Some(expand_collapse_state::EXPANDED);

        let mut combo_partial = el(control::COMBO_BOX, "Region", 220);
        combo_partial.expand_collapse_state = Some(expand_collapse_state::PARTIALLY_EXPANDED);

        let mut combo_closed = el(control::COMBO_BOX, "Language", 250);
        combo_closed.expand_collapse_state = Some(expand_collapse_state::COLLAPSED);

        let mut combo_leaf = el(control::COMBO_BOX, "Leaf", 280);
        combo_leaf.expand_collapse_state = Some(expand_collapse_state::LEAF_NODE);

        let mut pw = el(control::EDIT, "Password", 310);
        pw.is_password = true;
        pw.has_keyboard_focus = true;
        pw.toggle_state = Some(toggle_state::ON);
        pw.is_selected = true;
        pw.expand_collapse_state = Some(expand_collapse_state::EXPANDED);

        let window = UiaElement {
            control_type: control::WINDOW,
            name: "Settings".into(),
            is_enabled: true,
            process_id: 10,
            rect: [0, 0, 800, 600],
            children: vec![
                cb_checked,
                cb_unchecked,
                cb_mixed,
                toggle_btn,
                radio_selected,
                radio_unselected,
                combo_open,
                combo_partial,
                combo_closed,
                combo_leaf,
                pw,
            ],
            ..Default::default()
        };

        let ax_root = to_ax(&window, &start);
        let ax_pw = ax_root.children.last().unwrap();
        assert!(ax_pw.secure);
        assert!(!ax_pw.focused && !ax_pw.selected && !ax_pw.checked && !ax_pw.expanded);

        let q = AxQuery {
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
        };
        let out = run_query(&[ax_root], me, [800, 600], &q, Instant::now() + Duration::from_secs(5));
        let states_of = |name: &str| {
            out.matches
                .iter()
                .find(|m| m.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("missing match {name:?} in {:?}", out.matches))
                .states
                .clone()
        };
        assert_eq!(states_of("Newsletter"), ["enabled", "visible", "focused", "checked"]);
        assert_eq!(states_of("Terms"), ["enabled", "visible"]);
        assert_eq!(states_of("Mixed"), ["enabled", "visible"]);
        assert_eq!(states_of("Bold"), ["enabled", "visible", "checked"]);
        assert_eq!(states_of("Pro"), ["enabled", "visible", "selected"]);
        assert_eq!(states_of("Free"), ["enabled", "visible"]);
        assert_eq!(states_of("Country"), ["enabled", "visible", "expanded"]);
        assert_eq!(states_of("Region"), ["enabled", "visible", "expanded"]);
        assert_eq!(states_of("Language"), ["enabled", "visible"]);
        assert_eq!(states_of("Leaf"), ["enabled", "visible"]);
        assert!(
            out.matches.iter().all(|m| m.name.as_deref() != Some("Password")),
            "password field is never listed"
        );
    }
<<<<<<< HEAD
=======

    #[test]
    fn parses_aria_properties_and_falls_back_for_div_aria_controls() {
        use freefall_client_core::protocol::AxQuery;
        use freefall_client_core::query::run_query;

        assert_eq!(property::ARIA_PROPERTIES, 30102);
        assert!(property::DIALOG.contains(&property::ARIA_PROPERTIES));

        assert_eq!(parse_aria_properties(""), AriaStates::default());
        assert_eq!(
            parse_aria_properties("checked=true;selected=true;expanded=true"),
            AriaStates {
                checked: Some(true),
                selected: Some(true),
                expanded: Some(true),
                level: None,
            }
        );
        assert_eq!(
            parse_aria_properties("checked=mixed;selected=false;expanded=false;haspopup=listbox"),
            AriaStates {
                checked: Some(false),
                selected: Some(false),
                expanded: Some(false),
                level: None,
            }
        );
        assert_eq!(
            parse_aria_properties(" Checked = True ; aria-expanded = TRUE ; selected = False "),
            AriaStates {
                checked: Some(true),
                selected: Some(false),
                expanded: Some(true),
                level: None,
            }
        );
        assert_eq!(
            parse_aria_properties(r"roledescription=foo\;checked=true;selected=true"),
            AriaStates {
                checked: None,
                selected: Some(true),
                expanded: None,
                level: None,
            }
        );

        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let start = |pid: u32| (pid == 10).then_some(99);
        let el = |control_type, name: &str, y: i64, aria_properties: &str| UiaElement {
            control_type,
            name: name.into(),
            aria_properties: aria_properties.into(),
            is_enabled: true,
            process_id: 10,
            rect: [10, y, 160, 24],
            ..Default::default()
        };

        let div_cb = el(control::CHECK_BOX, "Terms Div", 10, "checked=true;readonly=false");
        let div_cb_off = el(control::CHECK_BOX, "Updates Div", 40, "checked=false");
        let div_radio = el(control::RADIO_BUTTON, "Pro Div", 70, "checked=true");
        let div_opt = el(control::LIST_ITEM, "Israel", 100, "selected=true;posinset=1;setsize=3");
        let div_combo = el(control::COMBO_BOX, "Country Div", 130, "expanded=true;haspopup=listbox");
        let mut div_leaf_combo = el(control::COMBO_BOX, "Region Div", 160, "expanded=true");
        div_leaf_combo.expand_collapse_state = Some(expand_collapse_state::LEAF_NODE);

        // Explicit native pattern state still wins over AriaProperties.
        let mut native_off = el(control::CHECK_BOX, "Native Off", 190, "checked=true");
        native_off.toggle_state = Some(toggle_state::OFF);
        let mut native_collapsed = el(control::COMBO_BOX, "Native Collapsed", 220, "expanded=true");
        native_collapsed.expand_collapse_state = Some(expand_collapse_state::COLLAPSED);

        // Password fields never expose ARIA states.
        let mut pw = el(control::EDIT, "Secret", 250, "checked=true;selected=true;expanded=true");
        pw.is_password = true;

        let window = UiaElement {
            control_type: control::WINDOW,
            name: "ARIA Form".into(),
            is_enabled: true,
            process_id: 10,
            rect: [0, 0, 800, 600],
            children: vec![
                div_cb,
                div_cb_off,
                div_radio,
                div_opt,
                div_combo,
                div_leaf_combo,
                native_off,
                native_collapsed,
                pw,
            ],
            ..Default::default()
        };

        let ax_root = to_ax(&window, &start);
        let ax_pw = ax_root.children.last().unwrap();
        assert!(!ax_pw.checked && !ax_pw.selected && !ax_pw.expanded);

        let q = AxQuery {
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
        };
        let out = run_query(&[ax_root], me, [800, 600], &q, Instant::now() + Duration::from_secs(5));
        let states_of = |name: &str| {
            out.matches
                .iter()
                .find(|m| m.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("missing match {name:?} in {:?}", out.matches))
                .states
                .clone()
        };
        assert_eq!(states_of("Terms Div"), ["enabled", "visible", "checked"]);
        assert_eq!(states_of("Updates Div"), ["enabled", "visible"]);
        assert_eq!(states_of("Pro Div"), ["enabled", "visible", "checked"]);
        assert_eq!(states_of("Israel"), ["enabled", "visible", "selected"]);
        assert_eq!(states_of("Country Div"), ["enabled", "visible", "expanded"]);
        assert_eq!(states_of("Region Div"), ["enabled", "visible", "expanded"]);
        assert_eq!(states_of("Native Off"), ["enabled", "visible"]);
        assert_eq!(states_of("Native Collapsed"), ["enabled", "visible"]);
    }

    #[test]
    fn parses_aria_heading_levels_and_preserves_role_and_exact_matching() {
        use freefall_client_core::protocol::AxQuery;
        use freefall_client_core::query::run_query;

        assert_eq!(parse_aria_properties("level=1").level, Some(1));
        assert_eq!(parse_aria_properties("level=2;posinset=1;setsize=4").level, Some(2));
        assert_eq!(
            parse_aria_properties(" aria-level = 3 ; expanded = true ").level,
            Some(3)
        );
        assert_eq!(parse_aria_properties("LEVEL=6").level, Some(6));
        assert_eq!(parse_aria_properties("level=0").level, None);
        assert_eq!(parse_aria_properties("level=-2").level, None);
        assert_eq!(parse_aria_properties("level=abc").level, None);
        assert_eq!(parse_aria_properties(r"roledescription=foo\;level=2").level, None);

        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let start = |pid: u32| (pid == 10).then_some(99);
        let heading = |name: &str, y: i64, aria_properties: &str| UiaElement {
            control_type: control::TEXT,
            name: name.into(),
            aria_role: "heading".into(),
            aria_properties: aria_properties.into(),
            is_enabled: true,
            process_id: 10,
            rect: [20, y, 400, 32],
            ..Default::default()
        };

        let mut with_help = heading("References", 220, "level=2");
        with_help.help_text = "Jump to citations".into();

        let empty_heading = heading("   ", 260, "level=2");

        let tree_row = UiaElement {
            control_type: control::LIST_ITEM,
            name: "Folder A".into(),
            aria_properties: "level=2;selected=true".into(),
            is_enabled: true,
            process_id: 10,
            rect: [20, 300, 200, 24],
            ..Default::default()
        };

        let mut pw_heading = heading("Secret", 340, "level=1");
        pw_heading.is_password = true;

        let mut doc = UiaElement {
            control_type: control::DOCUMENT,
            name: "Albert Einstein".into(),
            is_enabled: true,
            process_id: 10,
            rect: [0, 0, 800, 600],
            children: vec![
                heading("Albert Einstein", 20, "level=1"),
                heading("Life and career", 80, "level=2"),
                heading("Life and career overview", 120, "level=3"),
                heading("Plain heading", 170, ""),
                with_help,
                empty_heading,
                tree_row,
                pw_heading,
            ],
            ..Default::default()
        };
        let window = UiaElement {
            control_type: control::WINDOW,
            name: "Article".into(),
            is_enabled: true,
            process_id: 10,
            rect: [0, 0, 800, 600],
            children: vec![std::mem::take(&mut doc)],
            ..Default::default()
        };

        let ax_root = to_ax(&window, &start);
        let doc_node = &ax_root.children[0];
        // Heading role stays "heading" for core/brain protocol compatibility.
        assert_eq!(doc_node.children[0].role, "heading");
        assert_eq!(doc_node.children[0].title.as_deref(), Some("[h1] Albert Einstein"));
        assert_eq!(doc_node.children[0].label.as_deref(), Some("Albert Einstein"));
        assert_eq!(doc_node.children[1].title.as_deref(), Some("[h2] Life and career"));
        assert_eq!(doc_node.children[3].title.as_deref(), Some("Plain heading"));
        assert_eq!(doc_node.children[3].label, None);
        // Existing HelpText is preserved rather than overwritten.
        assert_eq!(doc_node.children[4].title.as_deref(), Some("[h2] References"));
        assert_eq!(doc_node.children[4].label.as_deref(), Some("Jump to citations"));
        // Unnamed headings do not invent a fake title.
        assert_eq!(doc_node.children[5].title, None);
        // Non-heading elements with aria-level do not get an [hN] prefix.
        assert_eq!(doc_node.children[6].role, "row");
        assert_eq!(doc_node.children[6].title.as_deref(), Some("Folder A"));
        assert!(doc_node.children[6].selected);
        // Password fields never expose heading level.
        assert_eq!(doc_node.children[7].title.as_deref(), Some("Secret"));

        // Outline query exposes heading levels and counts headings in summary.
        let outline_q = AxQuery {
            query_id: "o".into(),
            app: None,
            app_name: None,
            roles: None,
            text_contains: None,
            text_contains_any: None,
            outline: Some(true),
            within: None,
            only_visible: Some(false),
            only_interactive: Some(false),
            max_depth: Some(12),
            max_results: Some(40),
            timeout_ms: Some(400),
        };
        let outline = run_query(
            std::slice::from_ref(&ax_root),
            me,
            [800, 600],
            &outline_q,
            Instant::now() + Duration::from_secs(5),
        );
        let doc_match = outline.matches.iter().find(|m| m.role == "document").unwrap();
        assert!(
            doc_match.summary.as_deref().unwrap_or("").contains("6 headings"),
            "unexpected summary: {:?}",
            doc_match.summary
        );
        let heading_names: Vec<&str> = outline
            .matches
            .iter()
            .filter(|m| m.role == "heading")
            .filter_map(|m| m.name.as_deref())
            .collect();
        assert_eq!(
            heading_names,
            [
                "[h1] Albert Einstein",
                "[h2] Life and career",
                "[h3] Life and career overview",
                "Plain heading",
                "[h2] References",
            ]
        );

        // Role + exact text search still matches unprefixed heading name first.
        let exact_q = AxQuery {
            query_id: "h".into(),
            app: None,
            app_name: None,
            roles: Some(vec!["heading".into()]),
            text_contains: Some("Life and career".into()),
            text_contains_any: None,
            outline: None,
            within: None,
            only_visible: Some(true),
            only_interactive: Some(false),
            max_depth: Some(12),
            max_results: Some(1),
            timeout_ms: Some(400),
        };
        let exact = run_query(
            &[ax_root],
            me,
            [800, 600],
            &exact_q,
            Instant::now() + Duration::from_secs(5),
        );
        assert_eq!(exact.matches.len(), 1);
        assert_eq!(exact.matches[0].name.as_deref(), Some("[h2] Life and career"));
        assert_eq!(exact.matches[0].label.as_deref(), Some("Life and career"));
    }

    #[test]
    fn tree_cache_reuses_within_ttl_and_invalidates_on_epoch_title_and_key() {
        let target = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let other_target = TargetBinding {
            pid: 10,
            start_time: 100,
        };
        let region = [0.0, 0.0, 1280.0, 800.0];
        let frame = [1280, 800];
        let t0 = Instant::now();

        let opts = TreeOptions {
            read_values: false,
            max_depth: 25,
            deadline: Some(t0 + Duration::from_secs(1)),
            outline: false,
            only_visible: true,
        };
        let opts_other_deadline = TreeOptions {
            deadline: Some(t0 + Duration::from_secs(4)),
            ..opts
        };
        let key = TreeCacheKey::new(target, region, frame, opts, 40);
        assert_eq!(
            key,
            TreeCacheKey::new(target, region, frame, opts_other_deadline, 40),
            "per-call deadline must not split cache keys"
        );
        // Key differs on target, region, frame, and every option-relevant flag.
        assert_ne!(key, TreeCacheKey::new(other_target, region, frame, opts, 40));
        assert_ne!(
            key,
            TreeCacheKey::new(target, [10.0, 0.0, 1280.0, 800.0], frame, opts, 40)
        );
        assert_ne!(key, TreeCacheKey::new(target, region, [640, 400], opts, 40));
        assert_ne!(
            key,
            TreeCacheKey::new(
                target,
                region,
                frame,
                TreeOptions {
                    read_values: true,
                    ..opts
                },
                40
            )
        );
        assert_ne!(
            key,
            TreeCacheKey::new(target, region, frame, TreeOptions { max_depth: 13, ..opts }, 40)
        );
        assert_ne!(
            key,
            TreeCacheKey::new(
                target,
                region,
                frame,
                TreeOptions {
                    only_visible: false,
                    ..opts
                },
                40
            )
        );
        let outline_key_a = TreeCacheKey::new(
            target,
            region,
            frame,
            TreeOptions {
                outline: true,
                only_visible: true,
                max_depth: 10,
                ..opts
            },
            40,
        );
        let outline_key_b = TreeCacheKey::new(
            target,
            region,
            frame,
            TreeOptions {
                outline: true,
                only_visible: false,
                max_depth: 25,
                ..opts
            },
            40,
        );
        assert_eq!(
            outline_key_a, outline_key_b,
            "outline ignores only_visible and walks to max_depth_cap"
        );
        assert_ne!(key, outline_key_a);

        let content_read = TreeRead {
            nodes: vec![AxNode {
                role: "window".into(),
                title: Some("App".into()),
                owner: Some(target),
                children: vec![AxNode {
                    role: "button".into(),
                    title: Some("Save".into()),
                    owner: Some(target),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            truncated: false,
            timed_out: false,
        };
        let wins_v1 = vec![(100isize, "App - Page 1".to_string())];
        let wins_v2 = vec![(100isize, "App - Page 2".to_string())];

        let mut cache = TreeCache::default();
        let counter = InvalidationCounter::new();
        let ep0 = (counter.load(), 0);

        cache.insert(key.clone(), ep0, wins_v1.clone(), content_read.clone(), t0);
        // Hit within 2s TTL.
        assert_eq!(
            cache.get(&key, ep0, &wins_v1, t0 + Duration::from_millis(1500)),
            Some(content_read.clone())
        );
        // Different option key can coexist in the same turn.
        let outline_read = TreeRead {
            truncated: true,
            ..content_read.clone()
        };
        cache.insert(
            outline_key_a.clone(),
            ep0,
            wins_v1.clone(),
            outline_read.clone(),
            t0 + Duration::from_millis(100),
        );
        assert_eq!(
            cache.get(&key, ep0, &wins_v1, t0 + Duration::from_millis(500)),
            Some(content_read.clone())
        );
        assert_eq!(
            cache.get(&outline_key_a, ep0, &wins_v1, t0 + Duration::from_millis(500)),
            Some(outline_read.clone())
        );
        // Miss once TTL (> 2s) expires.
        assert_eq!(
            cache.get(&key, ep0, &wins_v1, t0 + TREE_CACHE_TTL + Duration::from_millis(1)),
            None
        );

        // Invalidate on window title change.
        cache.insert(key.clone(), ep0, wins_v1.clone(), content_read.clone(), t0);
        assert_eq!(cache.get(&key, ep0, &wins_v2, t0 + Duration::from_millis(50)), None);
        assert_eq!(
            cache.get(&key, ep0, &wins_v1, t0 + Duration::from_millis(60)),
            None,
            "mismatch clears stale entries"
        );

        // Invalidate on input/action counter bump.
        cache.insert(key.clone(), ep0, wins_v1.clone(), content_read.clone(), t0);
        counter.bump();
        let ep1 = (counter.load(), 0);
        assert_eq!(cache.get(&key, ep1, &wins_v1, t0 + Duration::from_millis(50)), None);

        // Invalidate on user input count change.
        cache.insert(key.clone(), ep1, wins_v1.clone(), content_read.clone(), t0);
        assert_eq!(
            cache.get(&key, (ep1.0, 1), &wins_v1, t0 + Duration::from_millis(50)),
            None
        );

        // Timed-out, empty, and chrome-only reads are never cached (preserves lazy retry).
        let timed_out_read = TreeRead {
            timed_out: true,
            ..content_read.clone()
        };
        assert!(!is_cacheable(&timed_out_read));
        let empty_read = TreeRead::default();
        assert!(!is_cacheable(&empty_read));
        let chrome_only_read = TreeRead {
            nodes: vec![AxNode {
                role: "window".into(),
                title: Some("Browser".into()),
                owner: Some(target),
                children: vec![AxNode {
                    role: "button".into(),
                    title: Some("Close".into()),
                    chrome: true,
                    owner: Some(target),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            truncated: false,
            timed_out: false,
        };
        assert!(!is_cacheable(&chrome_only_read));
        cache.insert(key.clone(), ep1, wins_v1.clone(), chrome_only_read, t0);
        assert_eq!(cache.get(&key, ep1, &wins_v1, t0 + Duration::from_millis(50)), None);
    }
>>>>>>> 2af5e83112f1fa51cd30442abc3a75f30482facd
}
