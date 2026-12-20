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
use windows::Win32::System::Variant::VT_UNKNOWN;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded, ExpandCollapseState_LeafNode,
    ExpandCollapseState_PartiallyExpanded, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern,
    ToggleState_Indeterminate, ToggleState_Off, ToggleState_On, TreeScope_Subtree, UIA_AriaPropertiesPropertyId,
    UIA_AriaRolePropertyId, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId,
    UIA_ControlTypePropertyId, UIA_CustomControlTypeId, UIA_DataGridControlTypeId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_ExpandCollapsePatternId, UIA_GroupControlTypeId,
    UIA_HasKeyboardFocusPropertyId, UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsDialogPropertyId,
    UIA_IsEnabledPropertyId, UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId, UIA_ListControlTypeId,
    UIA_NamePropertyId, UIA_PROPERTY_ID, UIA_PaneControlTypeId, UIA_ProcessIdPropertyId, UIA_ProgressBarControlTypeId,
    UIA_ScrollBarControlTypeId, UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId,
    UIA_SeparatorControlTypeId, UIA_TableControlTypeId, UIA_ThumbControlTypeId, UIA_TitleBarControlTypeId,
    UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId, UIA_ToolTipControlTypeId, UIA_TreeControlTypeId,
    UIA_ValuePatternId, UIA_WindowIsModalPropertyId,
};
use windows::core::BSTR;

use super::probe;
use crate::uia::{self, Patterns, UiaAct, UiaElement, control, expand_collapse_state, property, toggle_state};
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
const MAX_OUTLINE_NODES: usize = 8000;
const MAX_SCAN_NODES: usize = 25_000;
const MAX_DEPTH: usize = 40;

struct WalkState {
    opts: TreeOptions,
    save_live: bool,
    region: [f64; 4],
    kept: usize,
    scanned: usize,
    max_kept: usize,
    max_scanned: usize,
    walk_deadline: Option<Instant>,
    truncated: bool,
    timed_out: bool,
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
    /// Live elements of the last read, indexed by `UiaElement::handle`.
    store: Vec<IUIAutomationElement>,
    last: Vec<UiaElement>,
}

impl WinAx {
    pub fn new(background: bool) -> Result<WinAx, String> {
        // SAFETY: COM is initialized (MTA) by win::init.
        unsafe {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?;
            let cache = uia.CreateCacheRequest().map_err(err("cache request"))?;
            for id in property::CACHED {
                cache.AddProperty(UIA_PROPERTY_ID(id)).map_err(err("cache property"))?;
            }
            for id in property::DIALOG {
                // An older system refuses IsDialog: the others still tell a dialog.
                let _ = cache.AddProperty(UIA_PROPERTY_ID(id));
            }
            cache.SetTreeScope(TreeScope_Subtree).map_err(err("tree scope"))?;
            cache
                .SetTreeFilter(&uia.ControlViewCondition().map_err(err("control view"))?)
                .map_err(err("tree filter"))?;
            Ok(WinAx {
                background,
                uia,
                cache,
                store: Vec::new(),
                last: Vec::new(),
            })
        }
    }

    /// One cached element (or promoted children for unnamed outline wrappers)
    /// to the pure struct; its value read only when allowed.
    fn read_node(
        &mut self,
        e: &IUIAutomationElement,
        under_password: bool,
        under_dialog: bool,
        depth: usize,
        state: &mut WalkState,
    ) -> Result<Vec<UiaElement>, String> {
        state.scanned += 1;
        if state.scanned > state.max_scanned || state.kept >= state.max_kept {
            state.truncated = true;
            return Ok(Vec::new());
        }
        if depth > 0 && state.scanned % 64 == 0 && state.walk_deadline.is_some_and(|d| Instant::now() >= d) {
            state.truncated = true;
            state.timed_out = true;
            return Ok(Vec::new());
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
            let is_dialog = cached_bool(e, property::IS_DIALOG);
            let is_modal = cached_bool(e, property::WINDOW_IS_MODAL);
            let aria_role = cached_string(e, property::ARIA_ROLE);
            let is_dlg_hint = is_dialog || is_modal;
            if !state.save_live {
                if state.opts.outline {
                    if uia::outline_skip_node(control_type, &aria_role, "", is_dlg_hint, under_dialog) {
                        return Ok(Vec::new());
                    }
                } else if state.opts.only_visible
                    && uia::visible_query_skip_offscreen(control_type, rect, state.region, is_dlg_hint, under_dialog)
                {
                    return Ok(Vec::new());
                }
            }
            let automation_id = e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default();
            if !state.save_live
                && state.opts.outline
                && uia::outline_skip_node(control_type, &aria_role, &automation_id, is_dlg_hint, under_dialog)
            {
                return Ok(Vec::new());
            }
            let mut out = UiaElement {
                handle: 0,
                control_type,
                name: e.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                automation_id,
                help_text: e.CachedHelpText().map(|s| s.to_string()).unwrap_or_default(),
                is_enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                has_keyboard_focus: e.CachedHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false),
                toggle_state: cached_i32(e, property::TOGGLE_STATE),
                is_selected: cached_bool(e, property::SELECTION_ITEM_IS_SELECTED),
                expand_collapse_state: cached_i32(e, property::EXPAND_COLLAPSE_STATE),
                is_password,
                process_id: e.CachedProcessId().unwrap_or(0) as u32,
                class_name: e.CachedClassName().map(|s| s.to_string()).unwrap_or_default(),
                is_dialog,
                is_modal,
                aria_role,
                aria_properties: cached_string(e, property::ARIA_PROPERTIES),
                // Screen rect for now; mapped to frame pixels by `read_tree`.
                rect,
                ..Default::default()
            };
            let collapse_wrapper =
                !state.save_live && state.opts.outline && uia::is_unnamed_outline_wrapper(&out, under_dialog);
            if !collapse_wrapper {
                out.handle = if state.save_live {
                    let h = self.store.len();
                    self.store.push(e.clone());
                    h
                } else {
                    0
                };
                state.kept += 1;
            }
            if state.opts.read_values
                && !collapse_wrapper
                && state.opts.deadline.is_none_or(|d| Instant::now() < d)
                && uia::reads_value(control_type, is_password, under_password)
                && let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(v) = p.CurrentValue()
            {
                out.value = Some(uia::clip_value(&v.to_string()));
            }
            let skip_children = !state.save_live
                && state.opts.outline
                && uia::outline_skip_children(control_type, &out.aria_role, is_dlg_hint, under_dialog);
            if !is_password
                && !skip_children
                && let Ok(children) = e.GetCachedChildren()
            {
                let effective_max_depth = if !state.save_live && state.opts.outline {
                    MAX_DEPTH
                } else {
                    state.opts.max_depth
                };
                let n = children.Length().unwrap_or(0);
                if n > 0 && depth >= effective_max_depth {
                    if !state.save_live && (state.opts.outline || effective_max_depth == MAX_DEPTH) {
                        state.truncated = true;
                    }
                } else if n > 0 {
                    let child_under_dialog = under_dialog || uia::is_dialog(&out);
                    for i in 0..n {
                        if state.kept >= state.max_kept || state.scanned >= state.max_scanned {
                            state.truncated = true;
                            break;
                        }
                        if state.walk_deadline.is_some_and(|d| Instant::now() >= d) {
                            state.truncated = true;
                            state.timed_out = true;
                            break;
                        }
                        if let Ok(c) = children.GetElement(i) {
                            let child_nodes = self.read_node(
                                &c,
                                under_password || is_password,
                                child_under_dialog,
                                depth + 1,
                                state,
                            )?;
                            out.children.extend(child_nodes);
                        }
                    }
                }
            }
            Ok(if collapse_wrapper { out.children } else { vec![out] })
        }
    }

    fn read_tree(
        &mut self,
        target: TargetBinding,
        region: [f64; 4],
        frame: [u32; 2],
        opts: TreeOptions,
        save_live: bool,
    ) -> Result<TreeRead, String> {
        let opts = TreeOptions {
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
        let max_kept = if save_live || !opts.outline {
            MAX_NODES
        } else {
            MAX_OUTLINE_NODES
        };
        let max_scanned = if save_live { MAX_NODES } else { MAX_SCAN_NODES };
        let mut state = WalkState {
            opts,
            save_live,
            region,
            kept: 0,
            scanned: 0,
            max_kept,
            max_scanned,
            walk_deadline: opts.deadline,
            truncated: false,
            timed_out: false,
        };
        let mut roots = Vec::new();
        for hwnd in winlist::ax_windows(&classes) {
            if state.kept >= state.max_kept || state.scanned >= state.max_scanned {
                state.truncated = true;
                break;
            }
            if state.opts.deadline.is_some_and(|d| Instant::now() >= d) {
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
            // SAFETY: a window of the target, checked just above.
            let root = match unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root), &self.cache) } {
                Ok(r) => r,
                Err(_) => continue, // closed between the list and the read
            };
            let after_build = Instant::now();
            if state.opts.deadline.is_some_and(|md| after_build >= md) {
                state.timed_out = true;
            }
            state.walk_deadline = uia::walk_deadline_after_build(state.opts.deadline, after_build);
            for mut e in self.read_node(&root, false, false, 0, &mut state)? {
                map_rects(&mut e, region, frame);
                roots.push(e);
            }
        }
        let start = probe::memo_start_time();
        let nodes = roots.iter().map(|e| uia::to_ax(e, &start)).collect();
        if save_live {
            self.last = roots;
        }
        Ok(TreeRead {
            nodes,
            truncated: state.truncated,
            timed_out: state.timed_out,
        })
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
        };
        Ok(self.read_tree(target, region, frame, opts, true)?.nodes)
    }

    fn tree_with_options(
        &mut self,
        target: TargetBinding,
        region: [f64; 4],
        frame: [u32; 2],
        options: TreeOptions,
    ) -> Result<TreeRead, String> {
        self.read_tree(target, region, frame, options, false)
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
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
    use std::sync::mpsc;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        BM_SETCHECK, BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON, BS_PUSHBUTTON, CB_ADDSTRING, CBS_DROPDOWNLIST,
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HMENU, MSG, PostMessageW, PostQuitMessage,
        RegisterClassW, SendMessageW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_DESTROY, WNDCLASSW,
        WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
    };
    use windows::core::{PCWSTR, w};

    use super::*;

    const BST_CHECKED: usize = 1;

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
                opts: TreeOptions {
                    read_values: false,
                    max_depth: MAX_DEPTH,
                    deadline: None,
                    outline: false,
                    only_visible: false,
                },
                save_live: false,
                region: [0.0, 0.0, 400.0, 300.0],
                kept: 0,
                scanned: 0,
                max_kept: MAX_NODES,
                max_scanned: MAX_NODES,
                walk_deadline: None,
                truncated: false,
                timed_out: false,
            };
            let elems = ax.read_node(&root, false, false, 0, &mut state).unwrap();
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
}
