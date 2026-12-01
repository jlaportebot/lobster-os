//! Geometry of the Help window: sidebar, content viewport and scrollbar.
//! Pure maths, so it is host-tested for every window size.

use crate::wm::controls::Rect;

/// Preferred window size, clamped to the screen by [`initial_window`].
pub const PREFERRED_W: u32 = 900;
pub const PREFERRED_H: u32 = 620;
/// Width of the topic list on the left.
pub const SIDEBAR_W: u32 = 260;
/// Height of the window title strip.
pub const TITLE_H: u32 = 40;
/// Width of the scrollbar column at the right edge.
pub const SCROLLBAR_W: u32 = 14;
/// Padding between the viewport edges and the wrapped text.
pub const CONTENT_PAD: u32 = 24;
/// Paragraphs stay at a readable line length however wide the window is.
pub const MAX_CONTENT_W: u32 = 720;

/// Where everything sits, in client-area coordinates.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub sidebar: Rect,
    pub title: Rect,
    /// Scrolling content area (clips wrapped text).
    pub viewport: Rect,
    pub scrollbar: Rect,
    /// Left edge and width of the wrapped content inside the viewport.
    pub content_x: i32,
    pub content_w: u32,
}

/// Lay out a client area of `client_w` x `client_h` px.
#[must_use]
pub fn compute(client_w: u32, client_h: u32) -> Layout {
    let sidebar_w = SIDEBAR_W.min(client_w / 2);
    let main_x = sidebar_w as i32;
    let main_w = client_w - sidebar_w;
    let viewport_h = client_h.saturating_sub(TITLE_H);
    let bar_w = SCROLLBAR_W.min(main_w);
    let viewport_w = main_w - bar_w;
    let content_w = viewport_w
        .saturating_sub(2 * CONTENT_PAD)
        .min(MAX_CONTENT_W);
    Layout {
        sidebar: Rect::new(0, 0, sidebar_w, client_h),
        title: Rect::new(main_x, 0, main_w, TITLE_H.min(client_h)),
        viewport: Rect::new(main_x, TITLE_H as i32, viewport_w, viewport_h),
        scrollbar: Rect::new(
            main_x + viewport_w as i32,
            TITLE_H as i32,
            bar_w,
            viewport_h,
        ),
        content_x: main_x + CONTENT_PAD as i32,
        content_w,
    }
}

/// Position and size of a newly opened window: the preferred size clamped
/// to the screen minus the taskbar, centred in what is left.
#[must_use]
pub fn initial_window(screen_w: u32, screen_h: u32, panel_h: u32) -> (u32, u32, u32, u32) {
    let usable_h = screen_h.saturating_sub(panel_h);
    let w = PREFERRED_W.min(screen_w);
    let h = PREFERRED_H.min(usable_h);
    ((screen_w - w) / 2, (usable_h - h) / 2, w, h)
}
