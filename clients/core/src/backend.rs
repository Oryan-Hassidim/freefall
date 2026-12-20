//! The OS seams. Each client implements these for its platform; `fakes`
//! implements them for tests on any OS.

use std::time::Instant;

use crate::plan::PlannedEvent;
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::{AxElement, DisplayInfo, Mode};

/// One encoded frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The process the pixels came from: Some(binding) for a Private-mode
    /// frame built only from that process's windows, None for full screen.
    pub owner: Option<TargetBinding>,
}

pub trait Capture {
    /// Re-read the display layout before bounds are used for a frame
    /// (#748). Default: no-op for backends that already read live
    /// coordinates (X11) or cannot change (portal snapshots). The session
    /// calls this at the top of every capture cycle.
    fn refresh(&mut self) {}
    fn displays(&self) -> Vec<DisplayInfo>;
    /// `[x, y, w, h]` of a display in global points.
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]>;
    /// Top-level windows with their owning process (for Private mode).
    fn windows(&self) -> Vec<WindowInfo>;
    /// Capture what `plan` allows: its region, masked to `plan.keep` when set.
    /// Windows: Windows.Graphics.Capture (per window in Private mode).
    /// Linux: X11 per-window capture, or the ScreenCast portal on Wayland.
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum AxAction {
    Press,
    Focus,
    Insert(String),
}

/// Hints for bounded accessibility walks during filtered queries (`query_ui`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeOptions {
    /// Read field values (e.g. Windows ValuePattern). False skips cross-process
    /// value reads when the filtered query cannot need them.
    pub read_values: bool,
    /// Query traversal depth cap (window roots are depth 0). A backend may
    /// read one level deeper so the core can still report `truncated` when
    /// the query depth cuts children it would otherwise never see.
    pub max_depth: usize,
    /// Wall-clock deadline for tree materialization; on expiry the backend
    /// returns partial nodes read so far instead of continuing.
    pub deadline: Option<Instant>,
    /// Semantic outline query (`query_ui outline`): full-page walk (never
    /// viewport-limited), safe to prune chrome, decorative leaves, and
    /// unnamed empty wrappers during materialization.
    pub outline: bool,
    /// Normal filtered query asking only for elements inside the frame
    /// (ignored when `outline` is true).
    pub only_visible: bool,
    /// Query asks only for structural/semantic roles (e.g. `roles=["heading"]`
    /// without `within`) that a visible+structure cache already holds in full,
    /// even when `only_visible` is false.
    pub structure_only: bool,
}

/// Result of a bounded accessibility tree read (`tree_with_options`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TreeRead {
    pub nodes: Vec<AxNode>,
    /// True when the backend stopped early (node cap, depth cap, or budget
    /// expiry) and the returned tree is partial.
    pub truncated: bool,
    /// True when the backend's materialization budget expired.
    pub timed_out: bool,
}

pub trait Accessibility {
    /// The bound target's accessibility tree, rects in pixels of the frame
    /// that shows `region` at `frame` size. Reads only that process.
    /// Windows: UI Automation. Linux: AT-SPI.
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String>;
    /// Read the bound target's accessibility tree for building an element table
    /// (no live action handles needed). Defaults to `tree`; backends with a
    /// superset tree cache can reuse and populate that cache here so periodic
    /// captures do not trigger redundant OS tree builds.
    fn tree_for_table(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.tree(target, region, frame)
    }
    /// Bounded read for filtered queries (`query_ui`). Default forwards to `tree`.
    fn tree_with_options(
        &mut self,
        target: TargetBinding,
        region: [f64; 4],
        frame: [u32; 2],
        _options: TreeOptions,
    ) -> Result<TreeRead, String> {
        Ok(TreeRead {
            nodes: self.tree(target, region, frame)?,
            truncated: false,
            timed_out: false,
        })
    }
    /// Act on an element without the pointer (invoke, focus, set value).
    /// Returns the `observed.via` value: ax-press, ax-focus, ax-insert, ax-value.
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String>;
}

pub trait Input {
    /// `input_backend` in session.create.
    fn name(&self) -> &'static str;
    /// Post events. Background mode delivers to `target` only (no pointer
    /// takeover); drive mode posts system input. Returns `observed.via`.
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String>;
    /// Keys and buttons the agent holds down now (`plan::Held::names`). A
    /// backend that posts system input tracks them, leaves them out of its
    /// "user holds a modifier" check, and lets go of them in `release_all`.
    fn held(&self) -> Vec<String> {
        Vec::new()
    }
    /// Let go of everything the agent holds; returns what was released. The
    /// session calls it on Esc twice, user takeover, a failed post, `release
    /// all` and exit. A backend whose post fails part way through also
    /// releases before returning the error.
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Let go as a stop does (Esc twice, takeover, a failed post, exit): a
    /// held mouse button first goes back to where it went down
    /// (`Held::let_go_events`), so the control it was dragged onto does not
    /// fire. Backends that hold a button override it.
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_all()
    }
}

/// Every OS seam a client needs, boxed so the session is OS-neutral.
pub struct Backends {
    pub capture: Box<dyn Capture>,
    pub ax: Box<dyn Accessibility>,
    pub input: Box<dyn Input>,
    pub probe: Box<dyn ProcessProbe>,
}
