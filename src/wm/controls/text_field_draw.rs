//! Drawing a single-line [`TextField`] and finding the character under the
//! pointer. The line scrolls sideways so that the caret stays in view.

use super::text_field::TextField;
use super::Rect;
use crate::display::fb::FramebufferInfo;
use crate::display::graphics::{blend_rect, draw_rect_outline, fill_rect};
use crate::display::text::{self, TextStyle};
use crate::wm::theme;
use alloc::string::String;

/// Space between the box and its text.
const PAD_X: u32 = 8;
/// Caret width.
const CARET_W: u32 = 2;
/// Space above and below the caret and the selection.
const INSET_Y: u32 = 3;
/// Opacity of the selection over the text background.
const SELECTION_ALPHA: u8 = 96;
/// What a password shows for each character.
const MASK: &str = "*";

/// How one field is shown.
#[derive(Clone, Copy)]
pub struct FieldLook {
    pub style: TextStyle,
    /// Draw asterisks (passwords).
    pub is_masked: bool,
    pub is_focused: bool,
}

/// The text before byte `at` as drawn.
fn shown(field: &TextField, at: usize, is_masked: bool) -> String {
    let part = &field.text()[..at];
    match is_masked {
        true => MASK.repeat(part.chars().count()),
        false => part.into(),
    }
}

fn width_to(field: &TextField, at: usize, look: &FieldLook) -> u32 {
    text::width(&shown(field, at, look.is_masked), &look.style)
}

/// Pixels of text scrolled out to the left of the box.
fn scroll(field: &TextField, area: Rect, look: &FieldLook) -> u32 {
    let room = area.w.saturating_sub(2 * PAD_X + CARET_W);
    width_to(field, field.caret(), look).saturating_sub(room)
}

/// The byte offset of the character boundary nearest to screen column `x`.
pub fn index_at(field: &TextField, area: Rect, look: &FieldLook, x: u32) -> usize {
    let target = (x + scroll(field, area, look)).saturating_sub(origin(area).0 + PAD_X);
    let ends = field.text().char_indices().map(|(at, c)| at + c.len_utf8());
    core::iter::once(0)
        .chain(ends)
        .min_by_key(|&at| width_to(field, at, look).abs_diff(target))
        .unwrap_or(0)
}

/// The box's corner on the screen.
fn origin(area: Rect) -> (u32, u32) {
    (area.x.max(0) as u32, area.y.max(0) as u32)
}

/// Draw the box, the selection, the text and the caret.
pub fn draw(fb: &FramebufferInfo, field: &TextField, area: Rect, look: &FieldLook) {
    let theme = theme::current();
    let (ax, ay) = origin(area);
    let border = match look.is_focused {
        true => theme.input_border_focused,
        false => theme.input_border,
    };
    fill_rect(fb, ax, ay, area.w, area.h, theme.input_bg);
    draw_rect_outline(fb, ax, ay, area.w, area.h, border);
    let inner = fb.clipped(
        ax + PAD_X,
        ay,
        ax + area.w.saturating_sub(PAD_X - CARET_W),
        ay + area.h,
    );
    let left = scroll(field, area, look);
    let screen_x = |at| (ax + PAD_X + width_to(field, at, look)).saturating_sub(left);
    let (bar_y, bar_h) = (ay + INSET_Y, area.h.saturating_sub(2 * INSET_Y));
    if let Some((from, to)) = field.selection() {
        let x = screen_x(from).max(ax + PAD_X);
        let w = screen_x(to).saturating_sub(x);
        blend_rect(
            &inner,
            x,
            bar_y,
            w,
            bar_h,
            theme::accent_color(),
            SELECTION_ALPHA,
        );
    }
    draw_text(&inner, field, area, look, left);
    if look.is_focused {
        fill_rect(
            &inner,
            screen_x(field.caret()),
            bar_y,
            CARET_W,
            bar_h,
            theme.input_cursor,
        );
    }
}

/// The part of the text right of the scroll position.
fn draw_text(fb: &FramebufferInfo, field: &TextField, area: Rect, look: &FieldLook, left: u32) {
    let (ax, ay) = origin(area);
    let all = shown(field, field.text().len(), look.is_masked);
    let mut hidden = 0;
    let mut start = 0;
    for (at, c) in all.char_indices() {
        if hidden >= left {
            break;
        }
        hidden += text::width(c.encode_utf8(&mut [0; 4]), &look.style);
        start = at + c.len_utf8();
    }
    let x = ax + PAD_X + hidden.saturating_sub(left);
    let y = theme::centered_line_y(ay, area.h, &look.style);
    text::draw(fb, x, y, &all[start..], &look.style);
}
