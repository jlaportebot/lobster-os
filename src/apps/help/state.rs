//! Mutable state of the Help window, kept between frames.

use crate::wm::controls::scroll;
use crate::wm::controls::ControlState;

/// Pixels a keyboard arrow scrolls the content.
pub const SCROLL_STEP: i32 = 48;
/// Hit-region key of the scrollbar (topic keys start at 1).
pub const SCROLLBAR_KEY: u32 = 1000;

/// Everything the window remembers.
pub struct State {
    /// Index of the selected topic.
    pub selected: usize,
    /// Vertical scroll offset of the content.
    pub scroll: i32,
    /// Content height measured in the last frame.
    pub content_h: u32,
    /// Content viewport height from the last frame (for page keys).
    pub view_h: u32,
}

impl State {
    /// State of a freshly opened window.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            selected: 0,
            scroll: 0,
            content_h: 0,
            view_h: 0,
        }
    }

    /// Select a different topic and reset the scroll.
    pub fn go_to(&mut self, index: usize) {
        self.selected = index;
        self.scroll = 0;
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

static mut STATE: State = State::new();

/// The window state. Help runs on the single UI thread.
pub fn get() -> &'static mut State {
    // SAFETY: only the UI thread (input handlers and the render pass) calls
    // this, never reentrantly across a held borrow.
    unsafe { &mut *core::ptr::addr_of_mut!(STATE) }
}

static mut CONTROLS: ControlState = ControlState::new();

/// Focus and track state of the controls (separate from [`State`] so a
/// frame can borrow both at once).
pub fn controls() -> &'static mut ControlState {
    // SAFETY: same single-thread discipline as `get`.
    unsafe { &mut *core::ptr::addr_of_mut!(CONTROLS) }
}

/// Clamp `scroll` to the valid range for the current content and viewport.
pub fn clamp_scroll(scroll: i32, content_h: u32, view_h: u32) -> i32 {
    scroll::clamp_scroll(scroll, content_h, view_h)
}
