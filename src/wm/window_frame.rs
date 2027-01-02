//! Uniform window chrome
//!
//! Every app's render_to_windows path calls `draw_frame` first, then renders
//! its client area — giving the whole desktop one consistent themed window
//! frame (title bar, gradient accent, buttons, border) instead of per-app
//! ad-hoc chrome. Shadows, rounded corners and the edge line are the
//! compositor's, so the frame fills its surface.

use crate::display::graphics::draw_rect;
use crate::display::text::{self, Face};
use crate::wm::{theme, title_bar, window};

/// Height of the title bar inside the window's top border.
pub const TITLE_H: u32 = title_bar::HEIGHT - BORDER_W;
/// Title text size at the Medium font setting.
const TITLE_TEXT_PX: u32 = 14;
/// Gap between the window edge and the title text.
const TITLE_PAD_X: u32 = 10;
pub const BORDER_W: u32 = 2;

/// Screen position of a window's client-area origin given the window origin.
/// Shared by every hit-testing path so they agree with `draw_frame`.
#[must_use]
pub const fn client_origin(x: u32, y: u32) -> (u32, u32) {
    (x + BORDER_W, y + BORDER_W + TITLE_H)
}

/// Draw the uniform frame for a window (themed chrome). Returns the client
/// area (x, y, w, h) the app should render into.
#[allow(clippy::too_many_arguments)]
pub fn draw_frame(
    fb: &crate::display::fb::FramebufferInfo,
    win_id: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    title: &str,
    focused: bool,
) -> (u32, u32, u32, u32) {
    let theme = theme::current();

    draw_rect(fb, x, y, w, h, theme.win_bg);

    // Title bar
    let tb_color = if focused {
        theme.title_bar
    } else {
        theme.title_bar_unfocused
    };
    draw_rect(fb, x, y, w, title_bar::HEIGHT, tb_color);

    // Title text
    let tt_color = if focused {
        theme.title_text
    } else {
        theme.title_text_unfocused
    };
    let title_style = theme::chrome_text(Face::UiBold, TITLE_TEXT_PX, tt_color, TITLE_H);
    let title_y = y + theme::centered_line_y(0, title_bar::HEIGHT, &title_style);
    let title_room = title_bar::title_room(w).saturating_sub(TITLE_PAD_X);
    text::draw_fitted(
        fb,
        x + TITLE_PAD_X,
        title_y,
        title_room,
        title,
        &title_style,
    );
    let is_maximized = window::is_maximized(win_id);
    title_bar::draw(fb, win_id, (x, y, w), is_maximized, tt_color, theme);

    // Client area
    let cx = x + BORDER_W;
    let cy = y + BORDER_W + TITLE_H;
    let cw = w.saturating_sub(2 * BORDER_W);
    let ch = h.saturating_sub(TITLE_H + 2 * BORDER_W);
    (cx, cy, cw, ch)
}
