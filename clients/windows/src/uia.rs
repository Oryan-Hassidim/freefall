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
        "searchbox" => Some("searchfield"),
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
    pub busy: Option<bool>,
}

/// Parse semicolon-delimited UIA `AriaProperties` (`key=value`, `\;` escaped)
/// for `checked`, `selected`, `expanded`, `busy` state fallbacks and `level` on headings.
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
            "busy" => out.busy = Some(truthy),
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

/// Short-lived UIA tree cache TTL: repeated `query_ui` calls reuse the
/// materialized superset tree instead of calling `BuildCache` again;
/// input, UIA actions, user input, and window/title changes invalidate immediately.
pub const TREE_CACHE_TTL: Duration = Duration::from_secs(30);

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

/// Cache key for a filtered `WinAx` superset tree read: target and capture
/// coordinate mapping only (never per-query filter options or deadlines).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TreeCacheKey {
    pub target: TargetBinding,
    pub region_bits: [u64; 4],
    pub frame: [u32; 2],
}

impl TreeCacheKey {
    pub fn new(target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Self {
        TreeCacheKey {
            target,
            region_bits: region.map(f64_key),
            frame,
        }
    }
}

/// Window classes for Chromium/Edge/Firefox browsers whose web content lives
/// inside a UIA `document` node. While navigating, these windows still expose
/// browser toolbar/tab controls with no populated `document`, so they must not
/// be cached as settled page trees.
pub fn is_browser_window_class(class_name: &str) -> bool {
    class_name.eq_ignore_ascii_case("Chrome_WidgetWin_1")
        || class_name.eq_ignore_ascii_case("Chrome_WidgetWin_0")
        || class_name.eq_ignore_ascii_case("MozillaWindowClass")
}

/// Whether `nodes` contains at least one non-chrome, non-secure `document` node.
pub fn has_document(nodes: &[AxNode]) -> bool {
    fn walk(n: &AxNode) -> bool {
        if n.secure || n.chrome {
            return false;
        }
        if n.role == "document" {
            return true;
        }
        n.children.iter().any(walk)
    }
    nodes.iter().any(walk)
}

/// Whether `nodes` contains a non-secure `document` with at least one
/// content-bearing descendant (not just empty wrapper groups).
pub fn has_populated_document(nodes: &[AxNode]) -> bool {
    fn has_doc_content(n: &AxNode) -> bool {
        if n.secure || n.chrome {
            return false;
        }
        if !matches!(n.role.as_str(), "window" | "document" | "group") {
            return true;
        }
        n.children.iter().any(has_doc_content)
    }
    fn walk(n: &AxNode) -> bool {
        if n.secure || n.chrome {
            return false;
        }
        if n.role == "document" {
            return n.children.iter().any(has_doc_content);
        }
        n.children.iter().any(walk)
    }
    nodes.iter().any(walk)
}

/// Whether `nodes` contains any open non-secure dialog.
pub fn has_dialog(nodes: &[AxNode]) -> bool {
    fn walk(n: &AxNode) -> bool {
        if n.secure || n.chrome {
            return false;
        }
        n.dialog || n.children.iter().any(walk)
    }
    nodes.iter().any(walk)
}

/// True when a browser (or embedded document host) appears mid-navigation:
/// no open dialog, and either a browser top-level window or a `document` node
/// is present without any populated `document` content yet.
pub fn is_navigating_browser(roots: &[UiaElement], read: &TreeRead) -> bool {
    if read.timed_out || has_dialog(&read.nodes) {
        return false;
    }
    let expects_document =
        roots.iter().any(|r| is_browser_window_class(&r.class_name)) || has_document(&read.nodes);
    expects_document && !has_populated_document(&read.nodes)
}

/// True when a browser window is still streaming/loading a page: either a
/// `Document` exposes `busy=true` in `AriaProperties` (Chromium/Edge sets this
/// while `is_loaded == false`), or browser chrome outside any `Document` shows
/// an enabled `Stop` reload-cancel button. Used to avoid freezing a half-loaded
/// DOM snapshot into the 30s tree cache while HTML is still arriving.
pub fn is_browser_loading(roots: &[UiaElement]) -> bool {
    fn walk(e: &UiaElement, in_browser: bool, in_doc: bool) -> bool {
        if e.control_type == control::DOCUMENT {
            if parse_aria_properties(&e.aria_properties).busy == Some(true) {
                return true;
            }
            return e.children.iter().any(|c| walk(c, in_browser, true));
        }
        if in_browser && !in_doc && e.control_type == control::BUTTON && e.is_enabled {
            let name = e.name.trim();
            if name.eq_ignore_ascii_case("stop")
                || name.eq_ignore_ascii_case("stop loading")
                || name.eq_ignore_ascii_case("stop loading this page")
            {
                return true;
            }
        }
        e.children.iter().any(|c| walk(c, in_browser, in_doc))
    }
    roots
        .iter()
        .any(|r| walk(r, is_browser_window_class(&r.class_name), false))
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

/// Only complete (non-timed-out) reads with real client content (and, when a
/// `document` node is present, populated document content) are cached.
pub fn is_cacheable(read: &TreeRead) -> bool {
    !read.timed_out
        && has_client_content(&read.nodes)
        && (!has_document(&read.nodes) || has_populated_document(&read.nodes) || has_dialog(&read.nodes))
}

/// Mutable lookup into a tree by child-index path (`[root_idx, child_idx, ...]`).
pub fn node_at_path_mut<'a>(roots: &'a mut [AxNode], path: &[usize]) -> Option<&'a mut AxNode> {
    let (&first, rest) = path.split_first()?;
    let mut cur = roots.get_mut(first)?;
    for &idx in rest {
        cur = cur.children.get_mut(idx)?;
    }
    Some(cur)
}

fn is_blank(s: &Option<String>) -> bool {
    s.as_deref().is_none_or(|v| v.trim().is_empty())
}

fn clone_node(n: &AxNode, value: Option<String>, children: Vec<AxNode>) -> AxNode {
    AxNode {
        role: n.role.clone(),
        title: n.title.clone(),
        label: n.label.clone(),
        placeholder: n.placeholder.clone(),
        id: n.id.clone(),
        value,
        enabled: n.enabled,
        focused: n.focused,
        selected: n.selected,
        checked: n.checked,
        expanded: n.expanded,
        secure: n.secure,
        owner: n.owner,
        rect: n.rect,
        dialog: n.dialog,
        chrome: n.chrome,
        children,
    }
}

fn is_outline_atomic_control_role(role: &str) -> bool {
    matches!(
        role,
        "button" | "checkbox" | "radio" | "tab" | "menuitem" | "slider" | "field" | "searchfield" | "combobox"
    )
}

fn is_offscreen_prunable_role(role: &str) -> bool {
    matches!(
        role,
        "text"
            | "image"
            | "link"
            | "button"
            | "checkbox"
            | "radio"
            | "tab"
            | "menuitem"
            | "slider"
            | "field"
            | "searchfield"
            | "combobox"
    )
}

/// Project a cached superset `TreeRead` (materialized without outline pruning,
/// with `only_visible = false` and full `max_depth_cap`) to satisfy one
/// filtered query's `TreeOptions`.
pub fn project_cached_tree(
    superset: &TreeRead,
    frame: [u32; 2],
    opts: TreeOptions,
    max_depth_cap: usize,
) -> TreeRead {
    fn project_outline(
        n: &AxNode,
        under_dialog: bool,
        depth: usize,
        max_depth: usize,
        truncated: &mut bool,
    ) -> Vec<AxNode> {
        if n.chrome {
            return Vec::new();
        }
        let is_dlg = n.dialog;
        if !is_dlg && !under_dialog && n.children.is_empty() && matches!(n.role.as_str(), "text" | "image") {
            return Vec::new();
        }
        let collapse_wrapper = !under_dialog
            && !is_dlg
            && !n.secure
            && n.role == "group"
            && is_blank(&n.title)
            && is_blank(&n.label)
            && is_blank(&n.placeholder);
        let skip_children = !under_dialog && !is_dlg && is_outline_atomic_control_role(&n.role);
        let children = if n.secure || skip_children {
            Vec::new()
        } else if !n.children.is_empty() && depth >= max_depth {
            *truncated = true;
            Vec::new()
        } else {
            let child_under_dialog = under_dialog || is_dlg;
            let next_depth = if collapse_wrapper { depth } else { depth + 1 };
            let mut out = Vec::new();
            for c in &n.children {
                out.extend(project_outline(c, child_under_dialog, next_depth, max_depth, truncated));
            }
            out
        };
        if collapse_wrapper {
            children
        } else {
            vec![clone_node(n, None, children)]
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn project_filtered(
        n: &AxNode,
        under_dialog: bool,
        depth: usize,
        effective_max_depth: usize,
        max_depth_cap: usize,
        only_visible: bool,
        read_values: bool,
        frame_region: [f64; 4],
        truncated: &mut bool,
    ) -> Option<AxNode> {
        let is_dlg = n.dialog;
        if only_visible
            && !is_dlg
            && !under_dialog
            && is_strictly_offscreen(n.rect, frame_region)
            && (n.children.is_empty() || is_offscreen_prunable_role(&n.role))
        {
            return None;
        }
        let children = if n.secure {
            Vec::new()
        } else if !n.children.is_empty() && depth >= effective_max_depth {
            if effective_max_depth == max_depth_cap {
                *truncated = true;
            }
            Vec::new()
        } else {
            let child_under_dialog = under_dialog || is_dlg;
            n.children
                .iter()
                .filter_map(|c| {
                    project_filtered(
                        c,
                        child_under_dialog,
                        depth + 1,
                        effective_max_depth,
                        max_depth_cap,
                        only_visible,
                        read_values,
                        frame_region,
                        truncated,
                    )
                })
                .collect()
        };
        let value = if read_values && !n.secure {
            n.value.clone()
        } else {
            None
        };
        Some(clone_node(n, value, children))
    }

    let mut truncated = superset.truncated;
    let nodes = if opts.outline {
        let mut out = Vec::new();
        for root in &superset.nodes {
            out.extend(project_outline(root, false, 0, max_depth_cap, &mut truncated));
        }
        out
    } else {
        let effective_max_depth = opts.max_depth.min(max_depth_cap);
        let frame_region = [0.0, 0.0, frame[0] as f64, frame[1] as f64];
        superset
            .nodes
            .iter()
            .filter_map(|root| {
                project_filtered(
                    root,
                    false,
                    0,
                    effective_max_depth,
                    max_depth_cap,
                    opts.only_visible,
                    opts.read_values,
                    frame_region,
                    &mut truncated,
                )
            })
            .collect()
    };
    TreeRead {
        nodes,
        truncated,
        timed_out: superset.timed_out,
    }
}

/// How much of the UIA subtree a cached `TreeRead` materialized.
/// `VisibleAndStructure` prunes offscreen non-structural leaves inside the
/// target browser's UIA provider (cutting cold BuildCache + walk ~2x on large
/// web pages) while keeping all onscreen nodes plus every heading, landmark,
/// table, document, window, and dialog; `Full` includes offscreen leaves too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeCoverage {
    VisibleAndStructure,
    Full,
}

impl TreeCoverage {
    pub fn satisfies(self, required: Self) -> bool {
        matches!(
            (self, required),
            (Self::Full, _) | (Self::VisibleAndStructure, Self::VisibleAndStructure)
        )
    }
}

/// Minimum cache coverage needed for one filtered query or element-table read.
/// Non-browser apps keep `Full` (their trees are small and may not expose
/// browser `IsOffscreen`/landmark metadata reliably).
pub fn required_coverage(opts: TreeOptions, has_browser_window: bool) -> TreeCoverage {
    if has_browser_window && (opts.outline || opts.only_visible || opts.structure_only) {
        TreeCoverage::VisibleAndStructure
    } else {
        TreeCoverage::Full
    }
}

pub struct CachedTree<P = ()> {
    pub key: TreeCacheKey,
    pub coverage: TreeCoverage,
    pub read: TreeRead,
    /// True once all value-bearing fields (`EDIT`/`COMBO_BOX`) have been read into `read.nodes`.
    pub has_values: bool,
    /// Backend-private deferred value handles for lazy `read_values` fill.
    pub pending_values: P,
    stored_at: Instant,
}

/// Short-lived, epoch- and window-title-guarded cache of one materialized
/// superset `TreeRead` per target for filtered `query_ui` reads (`save_live == false` only).
pub struct TreeCache<P = ()> {
    ttl: Duration,
    epoch: (u64, u64),
    windows: Vec<(isize, String)>,
    entry: Option<CachedTree<P>>,
}

impl<P> Default for TreeCache<P> {
    fn default() -> Self {
        Self::new(TREE_CACHE_TTL)
    }
}

impl<P> TreeCache<P> {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            epoch: (0, 0),
            windows: Vec::new(),
            entry: None,
        }
    }

    pub fn clear(&mut self) {
        self.entry = None;
    }

    pub fn get_mut(
        &mut self,
        key: &TreeCacheKey,
        required: TreeCoverage,
        epoch: (u64, u64),
        windows: &[(isize, String)],
        now: Instant,
    ) -> Option<&mut CachedTree<P>> {
        if self.epoch != epoch || self.windows != windows {
            self.entry = None;
            return None;
        }
        let expired = self
            .entry
            .as_ref()
            .is_some_and(|e| now.checked_duration_since(e.stored_at).is_none_or(|age| age > self.ttl));
        if expired {
            self.entry = None;
            return None;
        }
        self.entry
            .as_mut()
            .filter(|e| &e.key == key && e.coverage.satisfies(required))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert(
        &mut self,
        key: TreeCacheKey,
        coverage: TreeCoverage,
        epoch: (u64, u64),
        windows: Vec<(isize, String)>,
        read: TreeRead,
        has_values: bool,
        pending_values: P,
        now: Instant,
    ) {
        if !is_cacheable(&read) {
            return;
        }
        self.epoch = epoch;
        self.windows = windows;
        self.entry = Some(CachedTree {
            key,
            coverage,
            read,
            has_values,
            pending_values,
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
    under_search: bool,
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
    let base_role = semantic_role(&e.aria_role).unwrap_or_else(|| role(e.control_type));
    // Report a search field by ARIA structure only (role="searchbox" or a
    // non-password edit/combobox inside an ARIA "search" landmark), never by
    // element name/label.
    let effective_role = if !e.is_password
        && under_search
        && matches!(e.control_type, control::EDIT | control::COMBO_BOX)
        && matches!(base_role, "field" | "combobox")
    {
        "searchfield"
    } else {
        base_role
    };
    let child_under_search = under_search || effective_role == "search";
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
        selected,
        checked,
        expanded,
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
                .map(|c| {
                    to_ax_with_chrome(
                        c,
                        start_time,
                        container_chrome,
                        child_caption_siblings,
                        child_under_search,
                    )
                })
                .collect()
        },
    }
}

/// `start_time` answers the start time of a pid (GetProcessTimes), so each
/// node carries the app instance it belongs to and the core can drop nodes
/// of any other process.
pub fn to_ax(e: &UiaElement, start_time: &dyn Fn(u32) -> Option<u64>) -> AxNode {
    to_ax_with_chrome(e, start_time, false, false, false)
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
        under_search: bool,
    ) -> Option<&'a UiaElement> {
        if e.is_password || start_time(e.process_id) != Some(target.start_time) || e.process_id != target.pid {
            return None;
        }
        let n = to_ax_with_chrome(
            &UiaElement {
                children: Vec::new(),
                ..e.clone()
            },
            start_time,
            false,
            false,
            under_search,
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
        let child_under_search = under_search || n.role == "search";
        e.children
            .iter()
            .find_map(|c| walk(c, el, start_time, target, child_under_search))
    }
    roots.iter().find_map(|r| walk(r, el, start_time, target, false))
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
                busy: None,
            }
        );
        assert_eq!(
            parse_aria_properties("checked=mixed;selected=false;expanded=false;haspopup=listbox"),
            AriaStates {
                checked: Some(false),
                selected: Some(false),
                expanded: Some(false),
                level: None,
                busy: None,
            }
        );
        assert_eq!(
            parse_aria_properties(" Checked = True ; aria-expanded = TRUE ; selected = False "),
            AriaStates {
                checked: Some(true),
                selected: Some(false),
                expanded: Some(true),
                level: None,
                busy: None,
            }
        );
        assert_eq!(
            parse_aria_properties(r"roledescription=foo\;checked=true;selected=true"),
            AriaStates {
                checked: None,
                selected: Some(true),
                expanded: None,
                level: None,
                busy: None,
            }
        );
        assert_eq!(parse_aria_properties("busy=true").busy, Some(true));
        assert_eq!(parse_aria_properties("aria-busy=false").busy, Some(false));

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
    fn tree_cache_reuses_superset_within_30s_ttl_and_invalidates_on_epoch_title_and_key() {
        use freefall_client_core::protocol::AxQuery;
        use freefall_client_core::query::run_query;

        assert_eq!(TREE_CACHE_TTL, Duration::from_secs(30));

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

        let key = TreeCacheKey::new(target, region, frame);
        assert_ne!(key, TreeCacheKey::new(other_target, region, frame));
        assert_ne!(key, TreeCacheKey::new(target, [10.0, 0.0, 1280.0, 800.0], frame));
        assert_ne!(key, TreeCacheKey::new(target, region, [640, 400]));

        let content_read = TreeRead {
            nodes: vec![AxNode {
                role: "window".into(),
                title: Some("App".into()),
                owner: Some(target),
                rect: [0, 0, 1280, 800],
                children: vec![
                    AxNode {
                        role: "button".into(),
                        title: Some("Close".into()),
                        chrome: true,
                        owner: Some(target),
                        rect: [1240, 8, 32, 24],
                        ..Default::default()
                    },
                    AxNode {
                        role: "group".into(),
                        owner: Some(target),
                        rect: [0, 40, 1280, 760],
                        children: vec![
                            AxNode {
                                role: "heading".into(),
                                title: Some("[h1] Einstein".into()),
                                label: Some("Einstein".into()),
                                enabled: true,
                                owner: Some(target),
                                rect: [20, 60, 400, 32],
                                ..Default::default()
                            },
                            AxNode {
                                role: "text".into(),
                                title: Some("Born 1879".into()),
                                enabled: true,
                                owner: Some(target),
                                rect: [20, 100, 200, 20],
                                ..Default::default()
                            },
                            AxNode {
                                role: "field".into(),
                                title: Some("Search".into()),
                                value: Some("relativity".into()),
                                enabled: true,
                                owner: Some(target),
                                rect: [20, 140, 200, 24],
                                ..Default::default()
                            },
                            AxNode {
                                role: "button".into(),
                                title: Some("Below Fold".into()),
                                enabled: true,
                                owner: Some(target),
                                rect: [20, 1500, 100, 28],
                                ..Default::default()
                            },
                        ],
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            truncated: false,
            timed_out: false,
        };
        let wins_v1 = vec![(100isize, "App - Page 1".to_string())];
        let wins_v2 = vec![(100isize, "App - Page 2".to_string())];

        let mut cache: TreeCache<()> = TreeCache::default();
        let counter = InvalidationCounter::new();
        let ep0 = (counter.load(), 0);

        cache.insert(
            key.clone(),
            TreeCoverage::Full,
            ep0,
            wins_v1.clone(),
            content_read.clone(),
            true,
            (),
            t0,
        );
        // Hit well past the old 2s TTL, within the 30s TTL.
        assert_eq!(
            cache
                .get_mut(&key, TreeCoverage::Full, ep0, &wins_v1, t0 + Duration::from_secs(25))
                .map(|c| c.read.clone()),
            Some(content_read.clone())
        );

        // One cached superset tree serves outline, visible-only, all-visible + values,
        // and depth-limited projections without rebuilding.
        let superset = &cache
            .get_mut(&key, TreeCoverage::Full, ep0, &wins_v1, t0 + Duration::from_secs(26))
            .unwrap()
            .read;

        // 1) Outline projection drops chrome + text leaf, collapses unnamed wrapper,
        //    and strips values while preserving heading + counts.
        let outline_proj = project_cached_tree(
            superset,
            frame,
            TreeOptions {
                read_values: false,
                max_depth: 40,
                deadline: None,
                outline: true,
                only_visible: false,
                structure_only: false,
            },
            40,
        );
        let win_children = &outline_proj.nodes[0].children;
        assert!(win_children.iter().all(|n| !n.chrome));
        assert!(win_children.iter().all(|n| n.role != "text"));
        assert!(
            win_children.iter().any(|n| n.role == "heading" && n.title.as_deref() == Some("[h1] Einstein")),
            "unnamed wrapper should be collapsed in outline projection: {win_children:?}"
        );
        assert!(
            win_children
                .iter()
                .find(|n| n.role == "field")
                .is_some_and(|n| n.value.is_none()),
            "outline projection must not leak field values"
        );
        let outline_out = run_query(
            &outline_proj.nodes,
            target,
            frame,
            &AxQuery {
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
            },
            Instant::now() + Duration::from_secs(5),
        );
        assert!(outline_out.matches.iter().any(|m| m.role == "heading"));

        // 2) only_visible=true, read_values=false drops offscreen leaf and strips values.
        let visible_proj = project_cached_tree(
            superset,
            frame,
            TreeOptions {
                read_values: false,
                max_depth: 13,
                deadline: None,
                outline: false,
                only_visible: true,
                structure_only: false,
            },
            40,
        );
        let group_children = &visible_proj.nodes[0].children[1].children;
        assert!(group_children.iter().all(|n| n.title.as_deref() != Some("Below Fold")));
        assert!(
            group_children
                .iter()
                .find(|n| n.role == "field")
                .is_some_and(|n| n.value.is_none())
        );

        // 3) only_visible=false, read_values=true keeps offscreen nodes and field values.
        let full_proj = project_cached_tree(
            superset,
            frame,
            TreeOptions {
                read_values: true,
                max_depth: 13,
                deadline: None,
                outline: false,
                only_visible: false,
                structure_only: false,
            },
            40,
        );
        let full_children = &full_proj.nodes[0].children[1].children;
        assert!(full_children.iter().any(|n| n.title.as_deref() == Some("Below Fold")));
        assert_eq!(
            full_children.iter().find(|n| n.role == "field").and_then(|n| n.value.as_deref()),
            Some("relativity")
        );

        // 4) max_depth projection cuts deeper children while letting run_query report truncated.
        let shallow_proj = project_cached_tree(
            superset,
            frame,
            TreeOptions {
                read_values: false,
                max_depth: 2, // query max_depth=1 + 1
                deadline: None,
                outline: false,
                only_visible: false,
                structure_only: false,
            },
            40,
        );
        assert!(!shallow_proj.nodes[0].children[1].children.is_empty());
        let shallow_out = run_query(
            &shallow_proj.nodes,
            target,
            frame,
            &AxQuery {
                query_id: "d".into(),
                app: None,
                app_name: None,
                roles: None,
                text_contains: None,
                text_contains_any: None,
                outline: None,
                within: None,
                only_visible: Some(false),
                only_interactive: Some(false),
                max_depth: Some(1),
                max_results: Some(40),
                timeout_ms: Some(400),
            },
            Instant::now() + Duration::from_secs(5),
        );
        assert!(shallow_out.truncated);

        // Miss once TTL (> 30s) expires.
        assert!(
            cache
                .get_mut(
                    &key,
                    TreeCoverage::Full,
                    ep0,
                    &wins_v1,
                    t0 + TREE_CACHE_TTL + Duration::from_millis(1)
                )
                .is_none()
        );

        // Invalidate on window title change.
        cache.insert(
            key.clone(),
            TreeCoverage::Full,
            ep0,
            wins_v1.clone(),
            content_read.clone(),
            true,
            (),
            t0,
        );
        assert!(
            cache
                .get_mut(&key, TreeCoverage::Full, ep0, &wins_v2, t0 + Duration::from_millis(50))
                .is_none()
        );
        assert!(
            cache
                .get_mut(&key, TreeCoverage::Full, ep0, &wins_v1, t0 + Duration::from_millis(60))
                .is_none(),
            "mismatch clears stale entry"
        );

        // Invalidate on input/action counter bump.
        cache.insert(
            key.clone(),
            TreeCoverage::Full,
            ep0,
            wins_v1.clone(),
            content_read.clone(),
            true,
            (),
            t0,
        );
        counter.bump();
        let ep1 = (counter.load(), 0);
        assert!(
            cache
                .get_mut(&key, TreeCoverage::Full, ep1, &wins_v1, t0 + Duration::from_millis(50))
                .is_none()
        );

        // Invalidate on user input count change.
        cache.insert(
            key.clone(),
            TreeCoverage::Full,
            ep1,
            wins_v1.clone(),
            content_read.clone(),
            true,
            (),
            t0,
        );
        assert!(
            cache
                .get_mut(
                    &key,
                    TreeCoverage::Full,
                    (ep1.0, 1),
                    &wins_v1,
                    t0 + Duration::from_millis(50)
                )
                .is_none()
        );

        // Two-tier coverage: VisibleAndStructure hits VisibleAndStructure, misses Full,
        // and Full satisfies both.
        cache.insert(
            key.clone(),
            TreeCoverage::VisibleAndStructure,
            ep1,
            wins_v1.clone(),
            content_read.clone(),
            true,
            (),
            t0,
        );
        assert!(
            cache
                .get_mut(
                    &key,
                    TreeCoverage::VisibleAndStructure,
                    ep1,
                    &wins_v1,
                    t0 + Duration::from_millis(10)
                )
                .is_some()
        );
        assert!(
            cache
                .get_mut(&key, TreeCoverage::Full, ep1, &wins_v1, t0 + Duration::from_millis(15))
                .is_none(),
            "Full query must miss a VisibleAndStructure cache entry so WinAx upgrades"
        );
        cache.insert(
            key.clone(),
            TreeCoverage::Full,
            ep1,
            wins_v1.clone(),
            content_read.clone(),
            true,
            (),
            t0,
        );
        assert!(
            cache
                .get_mut(
                    &key,
                    TreeCoverage::VisibleAndStructure,
                    ep1,
                    &wins_v1,
                    t0 + Duration::from_millis(20)
                )
                .is_some(),
            "Full cache entry must satisfy VisibleAndStructure queries too"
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
        cache.clear();
        cache.insert(
            key.clone(),
            TreeCoverage::Full,
            ep1,
            wins_v1.clone(),
            chrome_only_read,
            true,
            (),
            t0,
        );
        assert!(
            cache
                .get_mut(
                    &key,
                    TreeCoverage::VisibleAndStructure,
                    ep1,
                    &wins_v1,
                    t0 + Duration::from_millis(50)
                )
                .is_none()
        );
    }

    #[test]
    fn navigating_browser_without_populated_document_is_detected_and_not_cached() {
        let target = TargetBinding {
            pid: 99,
            start_time: 1234,
        };
        let toolbar_only_roots = vec![UiaElement {
            control_type: control::WINDOW,
            class_name: "Chrome_WidgetWin_1".into(),
            name: "Albert Einstein - Wikipedia - Microsoft Edge".into(),
            process_id: target.pid,
            is_enabled: true,
            children: vec![
                UiaElement {
                    control_type: control::BUTTON,
                    name: "Back".into(),
                    process_id: target.pid,
                    is_enabled: true,
                    ..Default::default()
                },
                UiaElement {
                    control_type: control::EDIT,
                    name: "Address and search bar".into(),
                    process_id: target.pid,
                    is_enabled: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }];
        let start = |pid| (pid == target.pid).then_some(target.start_time);
        let toolbar_only_read = TreeRead {
            nodes: toolbar_only_roots.iter().map(|e| to_ax(e, &start)).collect(),
            truncated: false,
            timed_out: false,
        };
        assert!(
            is_navigating_browser(&toolbar_only_roots, &toolbar_only_read),
            "Chrome_WidgetWin_1 with toolbar controls but no document is mid-navigation"
        );

        let empty_doc_read = TreeRead {
            nodes: vec![AxNode {
                role: "window".into(),
                title: Some("Albert Einstein - Wikipedia".into()),
                owner: Some(target),
                children: vec![AxNode {
                    role: "document".into(),
                    title: Some("Albert Einstein - Wikipedia".into()),
                    owner: Some(target),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            truncated: false,
            timed_out: false,
        };
        assert!(is_navigating_browser(&toolbar_only_roots, &empty_doc_read));
        assert!(!is_cacheable(&empty_doc_read));

        let loaded_read = TreeRead {
            nodes: vec![AxNode {
                role: "window".into(),
                title: Some("Albert Einstein - Wikipedia".into()),
                owner: Some(target),
                children: vec![AxNode {
                    role: "document".into(),
                    title: Some("Albert Einstein - Wikipedia".into()),
                    owner: Some(target),
                    children: vec![AxNode {
                        role: "heading".into(),
                        title: Some("[h1] Albert Einstein".into()),
                        owner: Some(target),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            truncated: false,
            timed_out: false,
        };
        assert!(!is_navigating_browser(&toolbar_only_roots, &loaded_read));
        assert!(is_cacheable(&loaded_read));

        // Non-browser native app (no browser class, no document) is never flagged as navigating.
        let native_roots = vec![UiaElement {
            control_type: control::WINDOW,
            class_name: "Notepad".into(),
            name: "Untitled - Notepad".into(),
            process_id: target.pid,
            is_enabled: true,
            ..Default::default()
        }];
        assert!(!is_navigating_browser(&native_roots, &toolbar_only_read));

        // Browser showing an open modal dialog without a document is not treated as mid-navigation.
        let mut dialog_read = toolbar_only_read.clone();
        dialog_read.nodes[0].children.push(AxNode {
            role: "window".into(),
            title: Some("Print".into()),
            dialog: true,
            owner: Some(target),
            ..Default::default()
        });
        assert!(!is_navigating_browser(&toolbar_only_roots, &dialog_read));
    }

    #[test]
    fn searchfield_maps_from_aria_searchbox_or_search_landmark_never_label() {
        let target = TargetBinding {
            pid: 77,
            start_time: 555,
        };
        let start = |pid| (pid == target.pid).then_some(target.start_time);
        let root = UiaElement {
            control_type: control::WINDOW,
            name: "Wikipedia".into(),
            process_id: target.pid,
            is_enabled: true,
            children: vec![
                // Plain edit named "Search" outside a search landmark must stay "field" (never label-based).
                UiaElement {
                    handle: 1,
                    control_type: control::EDIT,
                    name: "Address and search bar".into(),
                    process_id: target.pid,
                    is_enabled: true,
                    rect: [100, 40, 400, 30],
                    ..Default::default()
                },
                // Explicit ARIA searchbox maps to "searchfield".
                UiaElement {
                    handle: 2,
                    control_type: control::EDIT,
                    aria_role: "searchbox".into(),
                    name: "Find in page".into(),
                    process_id: target.pid,
                    is_enabled: true,
                    rect: [100, 80, 200, 30],
                    ..Default::default()
                },
                // Wikipedia-style edit/combobox inside an ARIA "search" landmark maps to "searchfield".
                UiaElement {
                    handle: 3,
                    control_type: control::GROUP,
                    aria_role: "search".into(),
                    process_id: target.pid,
                    is_enabled: true,
                    rect: [400, 140, 400, 40],
                    children: vec![
                        UiaElement {
                            handle: 4,
                            control_type: control::EDIT,
                            aria_role: "combobox".into(),
                            name: "Search Wikipedia".into(),
                            automation_id: "searchInput".into(),
                            process_id: target.pid,
                            is_enabled: true,
                            rect: [420, 150, 300, 30],
                            ..Default::default()
                        },
                        UiaElement {
                            handle: 5,
                            control_type: control::BUTTON,
                            name: "Search".into(),
                            process_id: target.pid,
                            is_enabled: true,
                            rect: [730, 150, 60, 30],
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let ax = to_ax(&root, &start);
        assert_eq!(ax.children[0].role, "field");
        assert_eq!(ax.children[1].role, "searchfield");
        assert_eq!(ax.children[2].role, "search");
        assert_eq!(ax.children[2].children[0].role, "searchfield");
        assert_eq!(ax.children[2].children[1].role, "button");

        let (table, _) = freefall_client_core::privacy::element_table(&[ax], target, [1280, 900]);
        let wiki_search = table
            .iter()
            .find(|el| el.title.as_deref() == Some("Search Wikipedia"))
            .expect("searchfield must appear in element_table");
        assert_eq!(wiki_search.role, "searchfield");
        let roots = [root];
        let located = locate(&roots, wiki_search, &start, target).expect("locate must find searchfield");
        assert_eq!(located.handle, 4);
    }

    #[test]
    fn required_coverage_uses_fast_visible_and_structure_only_for_browsers() {
        let base = TreeOptions {
            read_values: false,
            max_depth: 24,
            deadline: None,
            outline: false,
            only_visible: false,
            structure_only: false,
        };
        // Non-browser apps always require Full coverage.
        assert_eq!(
            required_coverage(TreeOptions { only_visible: true, ..base }, false),
            TreeCoverage::Full
        );
        assert_eq!(
            required_coverage(TreeOptions { outline: true, ..base }, false),
            TreeCoverage::Full
        );
        assert_eq!(
            required_coverage(TreeOptions { structure_only: true, ..base }, false),
            TreeCoverage::Full
        );
        // Browser windows use VisibleAndStructure for visible, outline, and structure-only queries.
        assert_eq!(
            required_coverage(TreeOptions { only_visible: true, ..base }, true),
            TreeCoverage::VisibleAndStructure
        );
        assert_eq!(
            required_coverage(TreeOptions { outline: true, ..base }, true),
            TreeCoverage::VisibleAndStructure
        );
        assert_eq!(
            required_coverage(TreeOptions { structure_only: true, ..base }, true),
            TreeCoverage::VisibleAndStructure
        );
        // Browser offscreen text/link queries (`only_visible=false`, not outline/structure_only) require Full.
        assert_eq!(required_coverage(base, true), TreeCoverage::Full);
    }

    #[test]
    fn browser_loading_detects_busy_document_and_chrome_stop_button() {
        let mut settled_doc = UiaElement {
            control_type: control::DOCUMENT,
            name: "Albert Einstein - Wikipedia".into(),
            aria_properties: "busy=false".into(),
            ..Default::default()
        };
        settled_doc.children.push(UiaElement {
            control_type: control::BUTTON,
            name: "Stop".into(), // in-page media button must not count as browser loading
            is_enabled: true,
            ..Default::default()
        });
        let settled_win = UiaElement {
            control_type: control::WINDOW,
            class_name: "Chrome_WidgetWin_1".into(),
            children: vec![
                UiaElement {
                    control_type: control::BUTTON,
                    name: "Refresh".into(),
                    is_enabled: true,
                    ..Default::default()
                },
                settled_doc,
            ],
            ..Default::default()
        };
        assert!(!is_browser_loading(&[settled_win]));

        let busy_win = UiaElement {
            control_type: control::WINDOW,
            class_name: "Chrome_WidgetWin_1".into(),
            children: vec![UiaElement {
                control_type: control::DOCUMENT,
                name: "Albert Einstein - Wikipedia".into(),
                aria_properties: "busy=true".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(is_browser_loading(&[busy_win]));

        let stop_win = UiaElement {
            control_type: control::WINDOW,
            class_name: "Chrome_WidgetWin_1".into(),
            children: vec![
                UiaElement {
                    control_type: control::BUTTON,
                    name: "Stop".into(),
                    is_enabled: true,
                    ..Default::default()
                },
                UiaElement {
                    control_type: control::DOCUMENT,
                    name: "Albert Einstein - Wikipedia".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(is_browser_loading(&[stop_win]));
    }
}
