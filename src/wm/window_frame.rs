//! Uniform window chrome
//!
//! Every app's render_to_windows path calls `draw_frame` first, then renders
//! its client area — giving the whole desktop one consistent themed window
//! frame (title bar, gradient accent, buttons, border) instead of per-app
//! ad-hoc chrome. Shadows, rounded corners and the edge line are the
//! compositor's, so the frame fills its surface.

use crate::display::graphics::{draw_rect, fill_rounded_rect};
use crate::display::text::{self, Face};
use crate::wm::theme;

pub const TITLE_H: u32 = 24;
/// Title text size at the Medium font setting.
const TITLE_TEXT_PX: u32 = 13;
/// Close-button glyph size at the Medium font setting.
const CLOSE_GLYPH_PX: u32 = 12;
/// Gap between the window edge and the title text.
const TITLE_PAD_X: u32 = 10;
/// Minimum gap between the title text and the close button.
const TITLE_BTN_GAP: u32 = 6;
pub const BORDER_W: u32 = 2;
pub const CLOSE_BTN_W: u32 = 36;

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
    _win_id: u32,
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
    draw_rect(
        fb,
        x + BORDER_W,
        y + BORDER_W,
        w.saturating_sub(2 * BORDER_W),
        TITLE_H,
        tb_color,
    );

    // Title text
    let tt_color = if focused {
        theme.title_text
    } else {
        theme.title_text_unfocused
    };
    let title_style = theme::chrome_text(Face::UiBold, TITLE_TEXT_PX, tt_color, TITLE_H);
    let title_y = y + BORDER_W + theme::centered_line_y(0, TITLE_H, &title_style);

    // Close button (top-right)
    let btn_x = x + w.saturating_sub(CLOSE_BTN_W + BORDER_W + 4);
    let btn_y = y + BORDER_W + 4;
    let btn_h = TITLE_H.saturating_sub(8);
    let title_room = btn_x.saturating_sub(x + TITLE_PAD_X + TITLE_BTN_GAP);
    text::draw_fitted(
        fb,
        x + TITLE_PAD_X,
        title_y,
        title_room,
        title,
        &title_style,
    );
    fill_rounded_rect(fb, btn_x, btn_y, CLOSE_BTN_W, btn_h, 6, theme.close_btn);
    let glyph_style = theme::chrome_text(Face::UiBold, CLOSE_GLYPH_PX, 0xFFFFFFFF, btn_h);
    text::draw_centered(
        fb,
        btn_x + CLOSE_BTN_W / 2,
        theme::centered_line_y(btn_y, btn_h, &glyph_style),
        "\u{2715}",
        &glyph_style,
    );

    // Client area
    let cx = x + BORDER_W;
    let cy = y + BORDER_W + TITLE_H;
    let cw = w.saturating_sub(2 * BORDER_W);
    let ch = h.saturating_sub(TITLE_H + 2 * BORDER_W);
    (cx, cy, cw, ch)
}
