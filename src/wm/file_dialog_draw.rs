//! Themed modal renderer for [`crate::wm::file_dialog::FileDialog`].
//!
//! Uses only tokens from [`crate::wm::theme::current`] so light and dark
//! themes both render cleanly without hardcoded colors.

use crate::display::fb::FramebufferInfo;
use crate::display::graphics;
use crate::wm::file_dialog::{DialogMode, FileDialog};
use crate::wm::theme;

const DIALOG_PAD: u32 = 12;
const ROW_H: u32 = 22;
const HEADER_H: u32 = 28;
const FOOTER_H: u32 = 44;
const BTN_W: u32 = 76;
const BTN_H: u32 = 26;

/// Draw `dialog` centered within the given framebuffer rectangle `(rx, ry, rw, rh)`.
pub fn draw(fb: &FramebufferInfo, dialog: &FileDialog, rx: u32, ry: u32, rw: u32, rh: u32) {
    if !dialog.visible {
        return;
    }
    let t = theme::current();
    graphics::draw_rect(fb, rx, ry, rw, rh, t.win_bg);
    graphics::draw_rect_outline(fb, rx, ry, rw, rh, t.win_border);
    draw_header(fb, dialog, rx, ry, rw, t.win_title_active, t.text_primary);
    draw_entries(fb, dialog, rx, ry + HEADER_H, rw, rh, &t);
    draw_footer(fb, dialog, rx, ry + rh.saturating_sub(FOOTER_H), rw, &t);
}

fn draw_header(
    fb: &FramebufferInfo,
    dialog: &FileDialog,
    rx: u32,
    ry: u32,
    rw: u32,
    bg: u32,
    fg: u32,
) {
    graphics::draw_rect(fb, rx, ry, rw, HEADER_H, bg);
    let title = match dialog.mode {
        DialogMode::Open => "Open File",
        DialogMode::Save => "Save File",
    };
    graphics::draw_text(fb, rx + DIALOG_PAD, ry + 6, title, fg, bg);
    let crumbs = dialog.breadcrumbs().join(" / ");
    let max_x = rx + rw.saturating_sub(DIALOG_PAD);
    let path_x = (rx + 100).min(max_x);
    graphics::draw_text(fb, path_x, ry + 6, &crumbs, fg, bg);
}

fn draw_entries(
    fb: &FramebufferInfo,
    dialog: &FileDialog,
    rx: u32,
    top_y: u32,
    rw: u32,
    rh: u32,
    t: &theme::Theme,
) {
    let list_h = rh.saturating_sub(HEADER_H + FOOTER_H);
    let max_rows = (list_h / ROW_H) as usize;
    for (i, entry) in dialog.entries.iter().take(max_rows).enumerate() {
        let row_y = top_y + (i as u32) * ROW_H;
        let is_sel = dialog.selected == Some(i);
        let bg = if is_sel { t.accent } else { t.win_bg };
        let fg = if is_sel {
            t.text_primary
        } else {
            t.text_secondary
        };
        graphics::draw_rect(fb, rx + 2, row_y, rw.saturating_sub(4), ROW_H, bg);
        let prefix = if entry.is_dir { "[DIR] " } else { "      " };
        let label = alloc::format!("{}{}", prefix, entry.name);
        graphics::draw_text(fb, rx + DIALOG_PAD, row_y + 4, &label, fg, bg);
    }
}

fn draw_footer(
    fb: &FramebufferInfo,
    dialog: &FileDialog,
    rx: u32,
    fy: u32,
    rw: u32,
    t: &theme::Theme,
) {
    graphics::draw_rect(
        fb,
        rx + 2,
        fy,
        rw.saturating_sub(4),
        FOOTER_H.saturating_sub(2),
        t.panel_bg,
    );
    let field_w = rw.saturating_sub(BTN_W * 2 + DIALOG_PAD * 4);
    let fx = rx + DIALOG_PAD;
    graphics::draw_rect(fb, fx, fy + 9, field_w, BTN_H, t.win_bg);
    graphics::draw_rect_outline(fb, fx, fy + 9, field_w, BTN_H, t.win_border);
    graphics::draw_text(
        fb,
        fx + 6,
        fy + 14,
        dialog.filename.text(),
        t.text_primary,
        t.win_bg,
    );

    let cancel_x = fx + field_w + DIALOG_PAD;
    draw_button(
        fb,
        cancel_x,
        fy + 9,
        "Cancel",
        t.panel_bg,
        t.text_primary,
        t.win_border,
    );
    let ok_label = if dialog.confirm_overwrite {
        "Overwrite"
    } else if dialog.mode == DialogMode::Save {
        "Save"
    } else {
        "Open"
    };
    let ok_x = cancel_x + BTN_W + DIALOG_PAD;
    draw_button(
        fb,
        ok_x,
        fy + 9,
        ok_label,
        t.accent,
        t.text_primary,
        t.win_border,
    );
}

fn draw_button(fb: &FramebufferInfo, x: u32, y: u32, label: &str, bg: u32, fg: u32, border: u32) {
    graphics::draw_rect(fb, x, y, BTN_W, BTN_H, bg);
    graphics::draw_rect_outline(fb, x, y, BTN_W, BTN_H, border);
    graphics::draw_text(fb, x + 8, y + 6, label, fg, bg);
}
