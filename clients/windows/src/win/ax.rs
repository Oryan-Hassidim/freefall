//! UI Automation on the bound target only: ElementFromHandleBuildCache on each
//! of the target's top-level windows with one cache request (control view,
//! subtree), then `uia::to_ax`. Field values are read afterwards for plain
//! text fields only; a password field, and anything under one, is never read.
//!
//! A Store app is read from its CoreWindow (winlist::owner), never from the
//! frame host that draws every Store app.
//!
//! Acting never touches the pointer: InvokePattern, TogglePattern,
//! SelectionItemPattern, ExpandCollapsePattern, ValuePattern.SetValue and
//! SetFocus on the element the session picked from the table, and as the last
//! press choice LegacyIAccessible DoDefaultAction (classic Win32 controls with
//! none of those patterns). One action is chosen in `uia::plan_act`; never a
//! password field.

use std::time::Instant;

use freefall_client_core::backend::{Accessibility, AxAction, TreeOptions, TreeRead};
use freefall_client_core::privacy::{AxNode, TargetBinding};
use freefall_client_core::protocol::AxElement;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::{VARIANT, VT_UNKNOWN};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded, ExpandCollapseState_LeafNode,
    ExpandCollapseState_PartiallyExpanded, HeadingLevel_None, IUIAutomation, IUIAutomationCacheRequest,
    IUIAutomationCondition, IUIAutomationElement, IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
    IUIAutomationTreeWalker, IUIAutomationValuePattern, ToggleState_Indeterminate, ToggleState_Off, ToggleState_On,
    TreeScope_Subtree, UIA_AriaPropertiesPropertyId, UIA_AriaRolePropertyId, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_CustomControlTypeId,
    UIA_DataGridControlTypeId, UIA_DocumentControlTypeId, UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_ExpandCollapsePatternId, UIA_GroupControlTypeId, UIA_HasKeyboardFocusPropertyId, UIA_HeadingLevelPropertyId,
    UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId,
    UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_LandmarkTypePropertyId, UIA_LegacyIAccessiblePatternId,
    UIA_ListControlTypeId, UIA_NamePropertyId, UIA_PROPERTY_ID, UIA_PaneControlTypeId, UIA_ProcessIdPropertyId,
    UIA_ProgressBarControlTypeId, UIA_ScrollBarControlTypeId, UIA_SelectionItemIsSelectedPropertyId,
    UIA_SelectionItemPatternId, UIA_SeparatorControlTypeId, UIA_TableControlTypeId, UIA_ThumbControlTypeId,
    UIA_TitleBarControlTypeId, UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId, UIA_ToolTipControlTypeId,
    UIA_TreeControlTypeId, UIA_ValuePatternId, UIA_WindowControlTypeId, UIA_WindowIsModalPropertyId,
};
use windows::core::BSTR;

use super::{monitor, probe};
use crate::uia::{
    self, InvalidationCounter, Patterns, TreeCache, TreeCacheKey, TreeCoverage, UiaAct, UiaElement, control,
    expand_collapse_state, property, toggle_state,
};
use crate::winlist;

// The pure module's ids are the SDK's: checked when this compiles for Windows.
const _: () = {
    assert!(UIA_BoundingRectanglePropertyId.0 == property::BOUNDING_RECTANGLE);
    assert!(UIA_ProcessIdPropertyId.0 == property::PROCESS_ID);
    assert!(UIA_ControlTypePropertyId.0 == property::CONTROL_TYPE);
    assert!(UIA_NamePropertyId.0 == property::NAME);
    assert!(UIA_HasKeyboardFocusPropertyId.0 == property::HAS_KEYBOARD_FOCUS);
    assert!(UIA_IsEnabledPropertyId.0 == property::IS_ENABLED);
    assert!(UIA_AutomationIdPropertyId.0 == property::AUTOMATION_ID);
    assert!(UIA_HelpTextPropertyId.0 == property::HELP_TEXT);
    assert!(UIA_IsPasswordPropertyId.0 == property::IS_PASSWORD);
    assert!(UIA_ClassNamePropertyId.0 == property::CLASS_NAME);
    assert!(UIA_ExpandCollapseExpandCollapseStatePropertyId.0 == property::EXPAND_COLLAPSE_STATE);
    assert!(UIA_WindowIsModalPropertyId.0 == property::WINDOW_IS_MODAL);
    assert!(UIA_SelectionItemIsSelectedPropertyId.0 == property::SELECTION_ITEM_IS_SELECTED);
    assert!(UIA_ToggleToggleStatePropertyId.0 == property::TOGGLE_STATE);
    assert!(UIA_IsDialogPropertyId.0 == property::IS_DIALOG);
    assert!(UIA_AriaRolePropertyId.0 == property::ARIA_ROLE);
    assert!(UIA_AriaPropertiesPropertyId.0 == property::ARIA_PROPERTIES);
    assert!(ToggleState_Off.0 == toggle_state::OFF);
    assert!(ToggleState_On.0 == toggle_state::ON);
    assert!(ToggleState_Indeterminate.0 == toggle_state::INDETERMINATE);
    assert!(ExpandCollapseState_Collapsed.0 == expand_collapse_state::COLLAPSED);
    assert!(ExpandCollapseState_Expanded.0 == expand_collapse_state::EXPANDED);
    assert!(ExpandCollapseState_PartiallyExpanded.0 == expand_collapse_state::PARTIALLY_EXPANDED);
    assert!(ExpandCollapseState_LeafNode.0 == expand_collapse_state::LEAF_NODE);
    assert!(UIA_TitleBarControlTypeId.0 == control::TITLE_BAR);
    assert!(UIA_ListControlTypeId.0 == control::LIST);
    assert!(UIA_ProgressBarControlTypeId.0 == control::PROGRESS_BAR);
    assert!(UIA_ScrollBarControlTypeId.0 == control::SCROLL_BAR);
    assert!(UIA_ToolTipControlTypeId.0 == control::TOOL_TIP);
    assert!(UIA_TreeControlTypeId.0 == control::TREE);
    assert!(UIA_CustomControlTypeId.0 == control::CUSTOM);
    assert!(UIA_GroupControlTypeId.0 == control::GROUP);
    assert!(UIA_ThumbControlTypeId.0 == control::THUMB);
    assert!(UIA_DataGridControlTypeId.0 == control::DATA_GRID);
    assert!(UIA_PaneControlTypeId.0 == control::PANE);
    assert!(UIA_TableControlTypeId.0 == control::TABLE);
    assert!(UIA_SeparatorControlTypeId.0 == control::SEPARATOR);
};

/// Bounds of one read, so a huge app cannot stall the session.
const MAX_NODES: usize = 3000;
const MAX_SCAN_NODES: usize = 25_000;
const MAX_DEPTH: usize = 40;
/// Materialization cap for `tree_for_table` cache-miss builds.
const TABLE_TREE_BUDGET: std::time::Duration = std::time::Duration::from_secs(4);
/// Polling bounds when a browser window is caught mid-navigation (no populated
/// `document` yet): lightweight UIA document-child probes (~3-15ms) wait inside
/// the materialization deadline until the new page exposes content before
/// paying for a full `BuildCache`.
const NAV_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);
const NAV_WAIT_CAP: std::time::Duration = std::time::Duration::from_millis(1500);
const NAV_BUILD_HEADROOM: std::time::Duration = std::time::Duration::from_millis(1000);

type PendingValues = Vec<(Vec<usize>, IUIAutomationElement)>;

struct WalkState {
    read_values: bool,
    collect_pending_values: bool,
    max_depth: usize,
    save_live: bool,
    kept: usize,
    scanned: usize,
    max_kept: usize,
    max_scanned: usize,
    value_deadline: Option<Instant>,
    walk_deadline: Option<Instant>,
    truncated: bool,
    timed_out: bool,
    path: Vec<usize>,
    pending_values: PendingValues,
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("uia: {what}: {e}")
}

/// A cached string property; empty when it is not cached, not supported or
/// not a string.
unsafe fn cached_string(e: &IUIAutomationElement, id: i32) -> String {
    // SAFETY: a cached read on an element from this thread's UIA client.
    unsafe { e.GetCachedPropertyValue(UIA_PROPERTY_ID(id)) }
        .ok()
        .and_then(|v| windows::core::BSTR::try_from(&v).ok())
        .map(|b| b.to_string())
        .unwrap_or_default()
}

/// A cached boolean property; false when it is not cached, not supported or
/// not a boolean.
unsafe fn cached_bool(e: &IUIAutomationElement, id: i32) -> bool {
    // SAFETY: a cached read on an element from this thread's UIA client.
    unsafe { e.GetCachedPropertyValueEx(UIA_PROPERTY_ID(id), true) }
        .ok()
        .filter(|v| !v.is_empty() && v.vt() != VT_UNKNOWN)
        .and_then(|v| bool::try_from(&v).ok())
        .unwrap_or(false)
}

/// A cached integer/enum property; None when not cached, not supported or not
/// an integer.
unsafe fn cached_i32(e: &IUIAutomationElement, id: i32) -> Option<i32> {
    // SAFETY: a cached read on an element from this thread's UIA client.
    unsafe { e.GetCachedPropertyValueEx(UIA_PROPERTY_ID(id), true) }
        .ok()
        .filter(|v| !v.is_empty() && v.vt() != VT_UNKNOWN)
        .and_then(|v| i32::try_from(&v).ok())
}

pub struct WinAx {
    /// Background mode (#747): focus-stealing UIA actions are refused.
    background: bool,
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    /// Faster browser cache request that prunes offscreen non-structural leaves
    /// inside the target process (`ControlView && (!IsOffscreen || HeadingLevel
    /// != None || LandmarkType != 0 || Document/Window/Table/DataGrid/Dialog)`).
    /// None on older Windows builds that reject any of those conditions.
    fast_cache: Option<IUIAutomationCacheRequest>,
    /// Lightweight probe helpers used only when a browser window is caught
    /// mid-navigation, avoiding repeated `BuildCache` calls during polling.
    doc_cond: Option<IUIAutomationCondition>,
    dialog_cond: Option<IUIAutomationCondition>,
    control_walker: Option<IUIAutomationTreeWalker>,
    /// Live elements of the last read, indexed by `UiaElement::handle`.
    store: Vec<IUIAutomationElement>,
    last: Vec<UiaElement>,
    /// Short-lived superset cache for filtered `query_ui` reads (`save_live == false`).
    tree_cache: TreeCache<PendingValues>,
    /// Shared counter bumped by `WinInput` and `WinAx::act`.
    invalidation: InvalidationCounter,
    #[cfg(test)]
    build_cache_calls: usize,
}

/// Build the integer-only `VisibleAndStructure` cache request. Returns `None`
/// on older Windows builds that do not support `HeadingLevel`/`LandmarkType`.
unsafe fn build_fast_cache(
    uia: &IUIAutomation,
    ctrl_view: &IUIAutomationCondition,
) -> Option<IUIAutomationCacheRequest> {
    // SAFETY: called during `WinAx::with_invalidation` on an MTA-initialized UIA client.
    unsafe {
        let not_off = uia
            .CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))
            .ok()?;
        let hl_none = uia
            .CreatePropertyCondition(UIA_HeadingLevelPropertyId, &VARIANT::from(HeadingLevel_None.0))
            .ok()?;
        let is_heading = uia.CreateNotCondition(&hl_none).ok()?;
        let lm_zero = uia
            .CreatePropertyCondition(UIA_LandmarkTypePropertyId, &VARIANT::from(0i32))
            .ok()?;
        let is_landmark = uia.CreateNotCondition(&lm_zero).ok()?;
        let is_doc = uia
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_DocumentControlTypeId.0))
            .ok()?;
        let is_win = uia
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_WindowControlTypeId.0))
            .ok()?;
        let is_tbl = uia
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_TableControlTypeId.0))
            .ok()?;
        let is_grid = uia
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_DataGridControlTypeId.0))
            .ok()?;
        let is_mod = uia
            .CreatePropertyCondition(UIA_WindowIsModalPropertyId, &VARIANT::from(true))
            .ok()?;

        let mut fast_or = uia.CreateOrCondition(&not_off, &is_heading).ok()?;
        fast_or = uia.CreateOrCondition(&fast_or, &is_landmark).ok()?;
        fast_or = uia.CreateOrCondition(&fast_or, &is_doc).ok()?;
        fast_or = uia.CreateOrCondition(&fast_or, &is_win).ok()?;
        fast_or = uia.CreateOrCondition(&fast_or, &is_tbl).ok()?;
        fast_or = uia.CreateOrCondition(&fast_or, &is_grid).ok()?;
        fast_or = uia.CreateOrCondition(&fast_or, &is_mod).ok()?;
        if let Ok(is_dlg) = uia.CreatePropertyCondition(UIA_IsDialogPropertyId, &VARIANT::from(true))
            && let Ok(with_dlg) = uia.CreateOrCondition(&fast_or, &is_dlg)
        {
            fast_or = with_dlg;
        }
        let fast_filter = uia.CreateAndCondition(ctrl_view, &fast_or).ok()?;

        let fast = uia.CreateCacheRequest().ok()?;
        for id in property::CACHED {
            fast.AddProperty(UIA_PROPERTY_ID(id)).ok()?;
        }
        for id in property::DIALOG {
            let _ = fast.AddProperty(UIA_PROPERTY_ID(id));
        }
        fast.SetTreeScope(TreeScope_Subtree).ok()?;
        fast.SetTreeFilter(&fast_filter).ok()?;
        Some(fast)
    }
}

impl WinAx {
    pub fn new(background: bool) -> Result<WinAx, String> {
        Self::with_invalidation(background, InvalidationCounter::new())
    }

    pub fn with_invalidation(background: bool, invalidation: InvalidationCounter) -> Result<WinAx, String> {
        // SAFETY: COM is initialized (MTA) by win::init.
        unsafe {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?;
            let ctrl_view = uia.ControlViewCondition().map_err(err("control view"))?;
            let cache = uia.CreateCacheRequest().map_err(err("cache request"))?;
            for id in property::CACHED {
                cache.AddProperty(UIA_PROPERTY_ID(id)).map_err(err("cache property"))?;
            }
            for id in property::DIALOG {
                // An older system refuses IsDialog: the others still tell a dialog.
                let _ = cache.AddProperty(UIA_PROPERTY_ID(id));
            }
            cache.SetTreeScope(TreeScope_Subtree).map_err(err("tree scope"))?;
            cache.SetTreeFilter(&ctrl_view).map_err(err("tree filter"))?;
            let fast_cache = build_fast_cache(&uia, &ctrl_view);
            let doc_cond = uia
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_DocumentControlTypeId.0))
                .ok();
            let dialog_cond = uia
                .CreatePropertyCondition(UIA_WindowIsModalPropertyId, &VARIANT::from(true))
                .ok()
                .map(|is_mod| {
                    uia.CreatePropertyCondition(UIA_IsDialogPropertyId, &VARIANT::from(true))
                        .ok()
                        .and_then(|is_dlg| uia.CreateOrCondition(&is_mod, &is_dlg).ok())
                        .unwrap_or(is_mod)
                });
            let control_walker = uia.ControlViewWalker().ok();
            Ok(WinAx {
                background,
                uia,
                cache,
                fast_cache,
                doc_cond,
                dialog_cond,
                control_walker,
                store: Vec::new(),
                last: Vec::new(),
                tree_cache: TreeCache::default(),
                invalidation,
                #[cfg(test)]
                build_cache_calls: 0,
            })
        }
    }

    /// Cheap (~3-15ms) check for whether any browser window now exposes either
    /// a `Document` with at least one control-view child or an open dialog.
    /// Called only AFTER an initial read saw a mid-navigation browser window.
    fn browser_doc_ready(&self, target: TargetBinding, browser_hwnds: &[isize]) -> bool {
        let (Some(doc_cond), Some(walker)) = (&self.doc_cond, &self.control_walker) else {
            return true;
        };
        for &hwnd in browser_hwnds {
            let (pid, root_hwnd) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid {
                continue;
            }
            // SAFETY: `root_hwnd` belongs to the bound target checked above.
            let Ok(root) = (unsafe { self.uia.ElementFromHandle(probe::hwnd(root_hwnd)) }) else {
                continue;
            };
            if let Ok(doc) = unsafe { root.FindFirst(TreeScope_Subtree, doc_cond) }
                && unsafe { walker.GetFirstChildElement(&doc) }.is_ok()
            {
                return true;
            }
            // Safe to check dialog here: no populated document subtree exists yet.
            if let Some(dialog_cond) = &self.dialog_cond
                && unsafe { root.FindFirst(TreeScope_Subtree, dialog_cond) }.is_ok()
            {
                return true;
            }
        }
        false
    }

    /// Poll cheaply until a navigating browser exposes document children or a
    /// dialog, or until the nav wait cap / materialization deadline headroom
    /// runs out. Returns `true` when it is worth running `BuildCache` again.
    fn wait_for_browser_doc_ready(
        &self,
        target: TargetBinding,
        browser_hwnds: &[isize],
        nav_wait_until: Instant,
        deadline: Option<Instant>,
    ) -> bool {
        loop {
            let now = Instant::now();
            let deadline_allows = deadline.is_none_or(|d| now + NAV_POLL_INTERVAL + NAV_BUILD_HEADROOM <= d);
            if now >= nav_wait_until || !deadline_allows {
                return false;
            }
            std::thread::sleep(NAV_POLL_INTERVAL.min(nav_wait_until.saturating_duration_since(now)));
            if self.browser_doc_ready(target, browser_hwnds) {
                return true;
            }
        }
    }

    fn current_epoch(&self) -> (u64, u64) {
        (self.invalidation.load(), monitor::user_input_count())
    }

    fn invalidate_cache(&mut self) {
        self.invalidation.bump();
        self.tree_cache.clear();
    }

    fn read_value(e: &IUIAutomationElement) -> Option<String> {
        // SAFETY: ValuePattern read on a non-password element of the bound target.
        unsafe {
            let p = e
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok()?;
            let v = p.CurrentValue().ok()?;
            Some(uia::clip_value(&v.to_string()))
        }
    }

    /// One cached element to the pure struct; its value read only when allowed
    /// (or deferred for lazy fill on cached superset trees).
    fn read_node(
        &mut self,
        e: &IUIAutomationElement,
        under_password: bool,
        depth: usize,
        state: &mut WalkState,
    ) -> Result<Option<UiaElement>, String> {
        state.scanned += 1;
        if state.scanned > state.max_scanned || state.kept >= state.max_kept {
            state.truncated = true;
            return Ok(None);
        }
        if depth > 0 && state.scanned % 64 == 0 && state.walk_deadline.is_some_and(|d| Instant::now() >= d) {
            state.truncated = true;
            state.timed_out = true;
            return Ok(None);
        }
        // SAFETY: cached reads on an element from this thread's UIA client.
        unsafe {
            let control_type = e.CachedControlType().map(|c| c.0).unwrap_or(0); // unknown: "group", never listed as a control
            let is_password = e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true); // unknown: treat as secret
            let r = e.CachedBoundingRectangle().unwrap_or_default();
            let rect = [
                r.left as i64,
                r.top as i64,
                (r.right - r.left) as i64,
                (r.bottom - r.top) as i64,
            ];
            let is_leaf_content = matches!(control_type, control::TEXT | control::IMAGE | control::HYPERLINK);
            let is_dialog = !is_leaf_content && cached_bool(e, property::IS_DIALOG);
            let is_modal = !is_leaf_content && cached_bool(e, property::WINDOW_IS_MODAL);
            let aria_role = cached_string(e, property::ARIA_ROLE);
            let automation_id = e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default();
            let mut out = UiaElement {
                handle: if state.save_live {
                    let h = self.store.len();
                    self.store.push(e.clone());
                    h
                } else {
                    0
                },
                control_type,
                name: e.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                automation_id,
                help_text: e.CachedHelpText().map(|s| s.to_string()).unwrap_or_default(),
                is_enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                has_keyboard_focus: e.CachedHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false),
                toggle_state: if is_leaf_content {
                    None
                } else {
                    cached_i32(e, property::TOGGLE_STATE)
                },
                is_selected: !is_leaf_content && cached_bool(e, property::SELECTION_ITEM_IS_SELECTED),
                expand_collapse_state: if is_leaf_content {
                    None
                } else {
                    cached_i32(e, property::EXPAND_COLLAPSE_STATE)
                },
                is_password,
                process_id: e.CachedProcessId().unwrap_or(0) as u32,
                // `class_name` is only inspected on top-level roots and Window
                // nodes (browser detection and Win32 `#32770` dialogs).
                class_name: if depth == 0 || control_type == control::WINDOW {
                    e.CachedClassName().map(|s| s.to_string()).unwrap_or_default()
                } else {
                    String::new()
                },
                is_dialog,
                is_modal,
                aria_role,
                aria_properties: cached_string(e, property::ARIA_PROPERTIES),
                // Screen rect for now; mapped to frame pixels by `read_tree`.
                rect,
                ..Default::default()
            };
            state.kept += 1;
            if uia::reads_value(control_type, is_password, under_password) {
                if state.read_values && state.value_deadline.is_none_or(|d| Instant::now() < d) {
                    out.value = Self::read_value(e);
                } else if state.collect_pending_values {
                    state.pending_values.push((state.path.clone(), e.clone()));
                }
            }
            if !is_password && let Ok(children) = e.GetCachedChildren() {
                let n = children.Length().unwrap_or(0);
                if n > 0 && depth >= state.max_depth {
                    if !state.save_live && state.max_depth == MAX_DEPTH {
                        state.truncated = true;
                    }
                } else if n > 0 {
                    for i in 0..n {
                        if state.kept >= state.max_kept || state.scanned >= state.max_scanned {
                            state.truncated = true;
                            break;
                        }
                        if state.scanned % 64 == 0 && state.walk_deadline.is_some_and(|d| Instant::now() >= d) {
                            state.truncated = true;
                            state.timed_out = true;
                            break;
                        }
                        if let Ok(c) = children.GetElement(i) {
                            let child_idx = out.children.len();
                            state.path.push(child_idx);
                            let child = self.read_node(&c, under_password || is_password, depth + 1, state)?;
                            state.path.pop();
                            if let Some(child_node) = child {
                                out.children.push(child_node);
                            }
                        }
                    }
                }
            }
            Ok(Some(out))
        }
    }

    fn read_tree(
        &mut self,
        target: TargetBinding,
        region: [f64; 4],
        frame: [u32; 2],
        opts: TreeOptions,
        save_live: bool,
        nav_poll: bool,
    ) -> Result<TreeRead, String> {
        let query_opts = TreeOptions {
            // A filtered query reads one level past its depth cap so the
            // core sees the cut children and reports `truncated`; the
            // element-table read keeps its exact cap.
            max_depth: if save_live {
                opts.max_depth.min(MAX_DEPTH)
            } else {
                opts.max_depth.saturating_add(1).min(MAX_DEPTH)
            },
            ..opts
        };
        if save_live {
            self.store.clear();
            self.last.clear();
        }
        if probe::start_time(target.pid) != Some(target.start_time) {
            self.tree_cache.clear();
            return Err("uia: the target app exited".into());
        }
        // Only the target's own top-level windows: no other process is read.
        // File Explorer's desktop and taskbars are left out (winlist::ax_windows).
        let windows = probe::windows();
        let classes: Vec<(isize, String)> = winlist::paint_order(&windows, target)
            .into_iter()
            .rev()
            .map(|(hwnd, _)| (hwnd, probe::class_name(probe::hwnd(hwnd))))
            .collect();
        let classes: Vec<(isize, &str)> = classes.iter().map(|(h, c)| (*h, c.as_str())).collect();
        let ax_hwnds = winlist::ax_windows(&classes);
        let browser_hwnds: Vec<isize> = ax_hwnds
            .iter()
            .copied()
            .filter(|&h| {
                classes
                    .iter()
                    .find(|(ch, _)| *ch == h)
                    .is_some_and(|(_, c)| uia::is_browser_window_class(c))
            })
            .collect();
        let has_browser_window = !browser_hwnds.is_empty();
        let required_coverage = uia::required_coverage(query_opts, has_browser_window);
        let use_fast_for_browser =
            !save_live && required_coverage == TreeCoverage::VisibleAndStructure && self.fast_cache.is_some();
        let cache_probe = if !save_live {
            let now = Instant::now();
            let epoch = self.current_epoch();
            let window_titles: Vec<(isize, String)> = ax_hwnds.iter().map(|&h| (h, probe::title(h))).collect();
            let key = TreeCacheKey::new(target, region, frame);
            if let Some(hit) = self
                .tree_cache
                .get_mut(&key, required_coverage, epoch, &window_titles, now)
            {
                if query_opts.read_values && !hit.has_values {
                    let pending = std::mem::take(&mut hit.pending_values);
                    let mut remaining = Vec::new();
                    let mut iter = pending.into_iter().enumerate();
                    while let Some((idx, (path, elem))) = iter.next() {
                        if idx > 0 && query_opts.deadline.is_some_and(|d| Instant::now() >= d) {
                            remaining.push((path, elem));
                            remaining.extend(iter.map(|(_, item)| item));
                            break;
                        }
                        if let Some(val) = Self::read_value(&elem)
                            && let Some(node) = uia::node_at_path_mut(&mut hit.read.nodes, &path)
                            && !node.secure
                        {
                            node.value = Some(val);
                        }
                    }
                    hit.has_values = remaining.is_empty();
                    hit.pending_values = remaining;
                }
                return Ok(uia::project_cached_tree(&hit.read, frame, query_opts, MAX_DEPTH));
            }
            Some((key, epoch, window_titles))
        } else {
            None
        };
        let max_kept = if save_live { MAX_NODES } else { MAX_SCAN_NODES };
        let max_scanned = if save_live { MAX_NODES } else { MAX_SCAN_NODES };
        let nav_wait_until = Instant::now() + NAV_WAIT_CAP;
        let mut state;
        let mut roots;
        let mut superset;
        let mut built_coverage;
        let mut titles_before_build;
        loop {
            titles_before_build = ax_hwnds.iter().map(|&h| (h, probe::title(h))).collect::<Vec<_>>();
            state = WalkState {
                read_values: query_opts.read_values,
                collect_pending_values: !save_live,
                max_depth: if save_live { query_opts.max_depth } else { MAX_DEPTH },
                save_live,
                kept: 0,
                scanned: 0,
                max_kept,
                max_scanned,
                value_deadline: query_opts.deadline,
                walk_deadline: query_opts.deadline,
                truncated: false,
                timed_out: false,
                path: Vec::new(),
                pending_values: Vec::new(),
            };
            roots = Vec::new();
            built_coverage = TreeCoverage::Full;
            for &hwnd in &ax_hwnds {
                if state.kept >= state.max_kept || state.scanned >= state.max_scanned {
                    state.truncated = true;
                    break;
                }
                if query_opts.deadline.is_some_and(|d| Instant::now() >= d) {
                    state.truncated = true;
                    state.timed_out = true;
                    break;
                }
                // A Store app is read from its CoreWindow: the frame around it
                // belongs to the frame host, and to_ax drops other processes' nodes.
                let (pid, root) = probe::owner_of(probe::hwnd(hwnd));
                if pid != target.pid {
                    continue; // changed owner between the list and the read
                }
                let use_fast = use_fast_for_browser && browser_hwnds.contains(&hwnd);
                let cache_req = if use_fast {
                    built_coverage = TreeCoverage::VisibleAndStructure;
                    self.fast_cache.as_ref().unwrap_or(&self.cache)
                } else {
                    &self.cache
                };
                #[cfg(test)]
                {
                    self.build_cache_calls += 1;
                }
                // SAFETY: a window of the target, checked just above.
                let root = match unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root), cache_req) } {
                    Ok(r) => r,
                    Err(_) => continue, // closed between the list and the read
                };
                let after_build = Instant::now();
                if query_opts.deadline.is_some_and(|md| after_build >= md) {
                    state.timed_out = true;
                }
                state.walk_deadline = uia::walk_deadline_after_build(query_opts.deadline, after_build);
                state.path.clear();
                state.path.push(roots.len());
                if let Some(mut e) = self.read_node(&root, false, 0, &mut state)? {
                    map_rects(&mut e, region, frame);
                    roots.push(e);
                }
            }
            let start = probe::memo_start_time();
            let nodes = roots.iter().map(|e| uia::to_ax(e, &start)).collect();
            superset = TreeRead {
                nodes,
                truncated: state.truncated,
                timed_out: state.timed_out,
            };
            if save_live || !nav_poll || !uia::is_navigating_browser(&roots, &superset) {
                break;
            }
            if has_browser_window
                && !self.wait_for_browser_doc_ready(target, &browser_hwnds, nav_wait_until, query_opts.deadline)
            {
                break;
            }
            if !has_browser_window {
                let now = Instant::now();
                let deadline_allows = query_opts
                    .deadline
                    .is_none_or(|d| now + NAV_POLL_INTERVAL + NAV_BUILD_HEADROOM <= d);
                if now >= nav_wait_until || !deadline_allows {
                    break;
                }
                std::thread::sleep(NAV_POLL_INTERVAL.min(nav_wait_until.saturating_duration_since(now)));
            }
        }
        if save_live {
            self.last = roots;
            Ok(superset)
        } else {
            let result = uia::project_cached_tree(&superset, frame, query_opts, MAX_DEPTH);
            if let Some((key, epoch, _initial_titles)) = cache_probe
                && self.current_epoch() == epoch
                && !uia::is_navigating_browser(&roots, &superset)
                && !uia::is_browser_loading(&roots)
            {
                let fresh_titles: Vec<(isize, String)> = ax_hwnds.iter().map(|&h| (h, probe::title(h))).collect();
                if fresh_titles == titles_before_build {
                    let has_values = state.pending_values.is_empty();
                    self.tree_cache.insert(
                        key,
                        built_coverage,
                        epoch,
                        fresh_titles,
                        superset,
                        has_values,
                        state.pending_values,
                        Instant::now(),
                    );
                }
            }
            Ok(result)
        }
    }

    fn patterns(e: &IUIAutomationElement) -> Patterns {
        // SAFETY: pattern queries on a live element; failures mean "not supported".
        unsafe {
            Patterns {
                invoke: e
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .is_ok(),
                toggle: e
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .is_ok(),
                selection_item: e
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .is_ok(),
                expand_collapse: e
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .is_ok(),
                value: e
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .is_ok(),
                default_action: e
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.CurrentDefaultAction())
                    .is_ok_and(|a| !a.is_empty()),
            }
        }
    }
}

fn map_rects(e: &mut UiaElement, region: [f64; 4], frame: [u32; 2]) {
    let r = e.rect;
    e.rect = uia::frame_rect([r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64], region, frame);
    for c in &mut e.children {
        map_rects(c, region, frame);
    }
}

impl Accessibility for WinAx {
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        let opts = TreeOptions {
            read_values: true,
            max_depth: MAX_DEPTH,
            deadline: None,
            outline: false,
            only_visible: false,
            structure_only: false,
        };
        Ok(self.read_tree(target, region, frame, opts, true, false)?.nodes)
    }

    fn tree_for_table(
        &mut self,
        target: TargetBinding,
        region: [f64; 4],
        frame: [u32; 2],
    ) -> Result<Vec<AxNode>, String> {
        // Reuse/populate the superset cache so periodic captures do not stall
        // the single-threaded client loop with redundant UIA builds, and
        // startup / post-navigation captures warm the cache for `query_ui`.
        // `nav_poll = false` avoids sleeping inside periodic capture when a
        // browser is still mid-navigation; the nav-cache guard keeps that
        // transient tree out of the cache for `query_ui` to poll cleanly.
        let opts = TreeOptions {
            read_values: true,
            max_depth: MAX_DEPTH,
            deadline: Some(Instant::now() + TABLE_TREE_BUDGET),
            outline: false,
            only_visible: true,
            structure_only: false,
        };
        Ok(self.read_tree(target, region, frame, opts, false, false)?.nodes)
    }

    fn tree_with_options(
        &mut self,
        target: TargetBinding,
        region: [f64; 4],
        frame: [u32; 2],
        options: TreeOptions,
    ) -> Result<TreeRead, String> {
        self.read_tree(target, region, frame, options, false, true)
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        self.invalidate_cache();
        let start = probe::memo_start_time();
        let found = uia::locate(&self.last, element, &start, target)
            .ok_or("stale_target")?
            .clone();
        let live = self.store.get(found.handle).ok_or("stale_target")?.clone();
        let mut e = found;
        e.patterns = Self::patterns(&live);
        // The current text, to append to (never read for a password field:
        // plan_act refuses those before anything is read or written).
        let current = if matches!(action, AxAction::Insert(_)) && !e.is_password {
            // SAFETY: ValuePattern on a live, non-password element of the target.
            unsafe {
                let p = live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok();
                if let Some(p) = &p
                    && p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true)
                {
                    return Err("bad_command: the field is read-only".into());
                }
                p.and_then(|p| p.CurrentValue().ok()).map(|v| v.to_string())
            }
        } else {
            None
        };
        let act = uia::plan_act(&e, action, current.as_deref(), self.background)?;
        // SAFETY: pattern calls on a live element of the bound target.
        unsafe {
            match &act {
                UiaAct::Invoke => live
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .and_then(|p| p.Invoke()),
                UiaAct::Toggle => live
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .and_then(|p| p.Toggle()),
                UiaAct::Select => live
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .and_then(|p| p.Select()),
                UiaAct::Expand => live
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.Expand()),
                UiaAct::DefaultAction => live
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.DoDefaultAction()),
                UiaAct::Focus => live.SetFocus(),
                UiaAct::SetValue(v) => live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.SetValue(&BSTR::from(v.as_str()))),
            }
        }
        .map_err(err("act"))?;
        Ok(act.via())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, mpsc};
    use std::time::Duration;

    use freefall_client_core::privacy::element_table;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        BM_SETCHECK, BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON, BS_PUSHBUTTON, CB_ADDSTRING, CBS_DROPDOWNLIST,
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HMENU, MSG, PostMessageW, PostQuitMessage,
        RegisterClassW, SendMessageW, SetWindowTextW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE,
        WM_DESTROY, WNDCLASSW, WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
    };
    use windows::core::{PCWSTR, w};

    use super::*;

    const BST_CHECKED: usize = 1;
    /// Serialize Win32 test windows owned by the test runner process so
    /// `probe::windows()` only observes one test window at a time.
    static TEST_WIN_LOCK: Mutex<()> = Mutex::new(());

    extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_DESTROY => {
                // SAFETY: ends the test window thread's message loop.
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            // SAFETY: standard default window procedure.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    #[test]
    fn cached_uia_reads_real_win32_control_states() {
        let _guard = TEST_WIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (tx, rx) = mpsc::channel::<isize>();
        let ui_thread = std::thread::spawn(move || {
            // SAFETY: creates a hidden (never shown) Win32 window for UIA testing.
            unsafe {
                let instance = GetModuleHandleW(None).unwrap();
                let class = w!("FreefallUiaStatesTestWindow");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wndproc),
                    hInstance: instance.into(),
                    lpszClassName: class,
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class,
                    w!("States Test"),
                    WS_POPUP | WS_VISIBLE,
                    -20_000,
                    -20_000,
                    400,
                    300,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                )
                .unwrap();

                let child = |cls: PCWSTR, title: PCWSTR, style: u32, id: isize, y: i32| {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        cls,
                        title,
                        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                        10,
                        y,
                        180,
                        24,
                        Some(hwnd),
                        Some(HMENU(id as *mut _)),
                        None,
                        None,
                    )
                    .unwrap()
                };

                let cb_checked = child(w!("BUTTON"), w!("Newsletter"), BS_AUTOCHECKBOX as u32, 1, 10);
                SendMessageW(cb_checked, BM_SETCHECK, Some(WPARAM(BST_CHECKED)), Some(LPARAM(0)));

                let _cb_unchecked = child(w!("BUTTON"), w!("Terms"), BS_AUTOCHECKBOX as u32, 2, 40);

                let radio_selected = child(w!("BUTTON"), w!("Pro"), BS_AUTORADIOBUTTON as u32, 3, 70);
                SendMessageW(radio_selected, BM_SETCHECK, Some(WPARAM(BST_CHECKED)), Some(LPARAM(0)));

                let _radio_unselected = child(w!("BUTTON"), w!("Free"), BS_AUTORADIOBUTTON as u32, 4, 100);

                let combo = child(w!("COMBOBOX"), w!("Country"), CBS_DROPDOWNLIST as u32, 5, 130);
                let item = w!("Israel");
                SendMessageW(
                    combo,
                    CB_ADDSTRING,
                    Some(WPARAM(0)),
                    Some(LPARAM(item.as_ptr() as isize)),
                );

                let _btn = child(w!("BUTTON"), w!("Save"), BS_PUSHBUTTON as u32, 6, 170);

                tx.send(hwnd.0 as isize).unwrap();

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        });

        let hwnd_raw = rx.recv().unwrap();
        let hwnd = probe::hwnd(hwnd_raw);
        let result = std::panic::catch_unwind(|| {
            // SAFETY: initialize MTA COM for UIA on this test thread.
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut ax = WinAx::new(true).unwrap();
            let root = unsafe { ax.uia.ElementFromHandleBuildCache(hwnd, &ax.cache) }.unwrap();
            let mut state = WalkState {
                read_values: false,
                collect_pending_values: false,
                max_depth: MAX_DEPTH,
                save_live: false,
                kept: 0,
                scanned: 0,
                max_kept: MAX_NODES,
                max_scanned: MAX_NODES,
                value_deadline: None,
                walk_deadline: None,
                truncated: false,
                timed_out: false,
                path: vec![0],
                pending_values: Vec::new(),
            };
            let elems = ax.read_node(&root, false, 0, &mut state).unwrap().into_iter().collect::<Vec<_>>();
            let start = probe::memo_start_time();
            let ax_nodes: Vec<AxNode> = elems.iter().map(|e| uia::to_ax(e, &start)).collect();
            let children = &ax_nodes[0].children;
            let find = |title: &str| {
                children
                    .iter()
                    .find(|n| n.title.as_deref() == Some(title))
                    .unwrap_or_else(|| panic!("missing {title:?} in {children:#?}"))
            };

            let nl = find("Newsletter");
            assert_eq!(nl.role, "checkbox");
            assert!(nl.checked, "checked Win32 checkbox: {nl:?}");
            assert!(!nl.selected && !nl.expanded);

            let terms = find("Terms");
            assert_eq!(terms.role, "checkbox");
            assert!(!terms.checked, "unchecked Win32 checkbox: {terms:?}");

            let pro = find("Pro");
            assert_eq!(pro.role, "radio");
            assert!(pro.selected, "selected Win32 radio: {pro:?}");
            assert!(!pro.checked && !pro.expanded);

            let free = find("Free");
            assert_eq!(free.role, "radio");
            assert!(!free.selected, "unselected Win32 radio: {free:?}");

            let save = find("Save");
            assert_eq!(save.role, "button");
            assert!(!save.checked && !save.selected && !save.expanded);
            let raw_find = |name: &str| {
                elems[0]
                    .children
                    .iter()
                    .find(|e| e.name == name)
                    .unwrap_or_else(|| panic!("missing raw {name:?}"))
            };
            assert_eq!(raw_find("Newsletter").toggle_state, Some(toggle_state::ON));
            assert_eq!(raw_find("Terms").toggle_state, Some(toggle_state::OFF));
            assert!(raw_find("Pro").is_selected);
            assert!(!raw_find("Free").is_selected);
            assert_eq!(raw_find("Save").toggle_state, None);
            assert_eq!(raw_find("Save").expand_collapse_state, None);

            let combo = children
                .iter()
                .find(|n| n.role == "combobox")
                .unwrap_or_else(|| panic!("missing combobox in {children:#?}"));
            assert!(!combo.expanded, "collapsed Win32 combobox: {combo:?}");
            let raw_combo = elems[0]
                .children
                .iter()
                .find(|e| e.control_type == control::COMBO_BOX)
                .unwrap();
            assert_eq!(raw_combo.expand_collapse_state, Some(expand_collapse_state::COLLAPSED));
        });

        // SAFETY: ask the test window thread to close cleanly even on panic.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        let _ = ui_thread.join();
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }

    #[test]
    fn winax_tree_cache_reuses_build_cache_invalidates_and_preserves_save_live() {
        let _guard = TEST_WIN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (tx, rx) = mpsc::channel::<isize>();
        let ui_thread = std::thread::spawn(move || {
            // SAFETY: creates an offscreen Win32 window for WinAx cache testing.
            unsafe {
                let instance = GetModuleHandleW(None).unwrap();
                let class = w!("FreefallUiaCacheTestWindow");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wndproc),
                    hInstance: instance.into(),
                    lpszClassName: class,
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class,
                    w!("Cache Test v1"),
                    WS_POPUP | WS_VISIBLE,
                    -20_000,
                    -20_000,
                    400,
                    300,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                )
                .unwrap();
                let _btn = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("BUTTON"),
                    w!("Save"),
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                    10,
                    10,
                    120,
                    28,
                    Some(hwnd),
                    Some(HMENU(std::ptr::dangling_mut())),
                    None,
                    None,
                )
                .unwrap();
                let _edit = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("EDIT"),
                    w!("einstein-1879"),
                    WS_CHILD | WS_VISIBLE,
                    10,
                    50,
                    160,
                    24,
                    Some(hwnd),
                    Some(HMENU(2 as *mut _)),
                    None,
                    None,
                )
                .unwrap();
                let _offscreen_btn = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("BUTTON"),
                    w!("Below Fold"),
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                    10,
                    900,
                    120,
                    28,
                    Some(hwnd),
                    Some(HMENU(3 as *mut _)),
                    None,
                    None,
                )
                .unwrap();

                tx.send(hwnd.0 as isize).unwrap();

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        });

        let hwnd_raw = rx.recv().unwrap();
        let hwnd = probe::hwnd(hwnd_raw);
        let result = std::panic::catch_unwind(|| {
            // SAFETY: initialize MTA COM for UIA on this test thread.
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let pid = std::process::id();
            let target = TargetBinding {
                pid,
                start_time: probe::start_time(pid).unwrap(),
            };
            let region = [-20_000.0, -20_000.0, 400.0, 300.0];
            let frame = [400, 300];
            let invalidation = InvalidationCounter::new();
            let mut ax = WinAx::with_invalidation(true, invalidation.clone()).unwrap();

            // 1) Outline query builds the superset tree once.
            let outline_opts = TreeOptions {
                read_values: false,
                max_depth: 24,
                deadline: Some(Instant::now() + Duration::from_secs(4)),
                outline: true,
                only_visible: false,
                structure_only: false,
            };
            let first = ax.tree_with_options(target, region, frame, outline_opts).unwrap();
            assert_eq!(ax.build_cache_calls, 1);
            assert_eq!(first.nodes[0].title.as_deref(), Some("Cache Test v1"));

            // 2) Visible-only filtered query hits the same cached superset tree.
            let visible_opts = TreeOptions {
                read_values: false,
                max_depth: 12,
                deadline: Some(Instant::now() + Duration::from_secs(3)),
                outline: false,
                only_visible: true,
                structure_only: false,
            };
            let visible = ax.tree_with_options(target, region, frame, visible_opts).unwrap();
            assert_eq!(ax.build_cache_calls, 1, "visible query must hit superset cache");
            assert!(
                visible.nodes[0]
                    .children
                    .iter()
                    .any(|n| n.title.as_deref() == Some("Save"))
            );
            assert!(
                visible.nodes[0]
                    .children
                    .iter()
                    .all(|n| n.title.as_deref() != Some("Below Fold")),
                "only_visible projection drops strictly offscreen button"
            );
            assert!(
                visible.nodes[0]
                    .children
                    .iter()
                    .find(|n| n.role == "field")
                    .is_some_and(|n| n.value.is_none()),
                "read_values=false omits field values"
            );

            // 3) Full query with read_values=true + only_visible=false + different max_depth
            //    ALSO hits the superset cache (lazily filling EDIT value without BuildCache).
            let values_opts = TreeOptions {
                read_values: true,
                max_depth: 24,
                deadline: Some(Instant::now() + Duration::from_secs(3)),
                outline: false,
                only_visible: false,
                structure_only: false,
            };
            let with_values = ax.tree_with_options(target, region, frame, values_opts).unwrap();
            assert_eq!(
                ax.build_cache_calls, 1,
                "read_values + only_visible=false + max_depth change must hit superset cache"
            );
            assert!(
                with_values.nodes[0]
                    .children
                    .iter()
                    .any(|n| n.title.as_deref() == Some("Below Fold")),
                "only_visible=false keeps offscreen button from cached superset"
            );
            assert_eq!(
                with_values.nodes[0]
                    .children
                    .iter()
                    .find(|n| n.role == "field")
                    .and_then(|n| n.value.as_deref()),
                Some("einstein-1879"),
                "lazy ValuePattern fill must populate cached EDIT field"
            );

            // 4) Subsequent read_values=false query still hits and strips cached values.
            let visible_again = ax.tree_with_options(target, region, frame, visible_opts).unwrap();
            assert_eq!(ax.build_cache_calls, 1);
            assert_eq!(visible, visible_again);

            // 4b) tree_for_table hits the same superset cache with zero extra BuildCache calls.
            let cached_table_tree = ax.tree_for_table(target, region, frame).unwrap();
            assert_eq!(ax.build_cache_calls, 1, "tree_for_table must reuse superset cache");
            let (cached_table, _) = element_table(&cached_table_tree, target, frame);
            assert!(
                cached_table
                    .iter()
                    .any(|e| e.role == "button" && e.title.as_deref() == Some("Save")),
                "cached tree_for_table must preserve visible table controls"
            );
            assert!(
                cached_table
                    .iter()
                    .any(|e| e.role == "field" && e.value.as_deref() == Some("einstein-1879")),
                "cached tree_for_table must preserve field values"
            );

            // Window title change invalidates the cache; tree_for_table populates it
            // for subsequent filtered queries (avoiding startup/post-nav double builds).
            // SAFETY: valid test window handle.
            unsafe {
                SetWindowTextW(hwnd, w!("Cache Test v2")).unwrap();
            }
            let warmed_by_table = ax.tree_for_table(target, region, frame).unwrap();
            assert_eq!(ax.build_cache_calls, 2, "title change must invalidate cache");
            assert_eq!(warmed_by_table[0].title.as_deref(), Some("Cache Test v2"));
            let after_title = ax.tree_with_options(target, region, frame, visible_opts).unwrap();
            assert_eq!(
                ax.build_cache_calls, 2,
                "filtered query after tree_for_table must reuse warmed superset cache"
            );
            assert_eq!(after_title.nodes[0].title.as_deref(), Some("Cache Test v2"));

            // Shared input counter bump invalidates the cache.
            invalidation.bump();
            let _ = ax.tree_with_options(target, region, frame, visible_opts).unwrap();
            assert_eq!(ax.build_cache_calls, 3, "input invalidation must rebuild");

            // save_live (`tree`) always builds fresh and populates store/last,
            // and subsequent cached queries do not disturb save_live store.
            let live_tree = ax.tree(target, region, frame).unwrap();
            assert_eq!(ax.build_cache_calls, 4);
            let store_len = ax.store.len();
            let last_len = ax.last.len();
            assert!(store_len >= 2 && last_len >= 1);

            let _ = ax.tree_with_options(target, region, frame, visible_opts).unwrap();
            assert_eq!(ax.build_cache_calls, 4, "query cache still hits after tree()");
            assert_eq!(ax.store.len(), store_len, "save_live store must stay intact");
            assert_eq!(ax.last.len(), last_len, "save_live last must stay intact");

            // Acting through WinAx::act uses save_live store AND invalidates query cache.
            let (table, _) = element_table(&live_tree, target, frame);
            let save_el = table
                .iter()
                .find(|e| e.role == "button" && e.title.as_deref() == Some("Save"))
                .unwrap_or_else(|| panic!("missing Save button in {table:?}"));
            let via = ax.act(target, save_el, &AxAction::Press).unwrap();
            assert_eq!(via, "ax-press");

            let _ = ax.tree_with_options(target, region, frame, visible_opts).unwrap();
            assert_eq!(ax.build_cache_calls, 5, "WinAx::act must invalidate query cache");
        });

        // SAFETY: ask the test window thread to close cleanly even on panic.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        let _ = ui_thread.join();
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }
}
