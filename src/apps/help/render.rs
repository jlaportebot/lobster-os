//! Draws one frame of the Help window: a sidebar of topics and scrolling
//! wrapped content.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::content::{self, Block};
use super::layout;
use super::state;
use crate::display::text::{self, Face};
use crate::wm::controls::{self, style, Rect, Ui, LABEL_PX};
use crate::wm::hit_region::HitKind;
use crate::wm::theme;

/// Height of one sidebar topic row and the gap between rows.
const SIDEBAR_ITEM_H: u32 = 36;
const SIDEBAR_GAP: u32 = 4;
/// Padding inside the sidebar.
const SIDEBAR_PAD: i32 = 10;
/// Text size of the window title.
const TITLE_PX: u32 = 22;
/// Text size of body text.
const BODY_PX: u32 = 15;
/// Extra vertical gap after each block.
const BLOCK_GAP: u32 = 10;
/// Gap between a heading and what follows it.
const HEADING_GAP: u32 = 16;
/// Horizontal gap between the shortcut keys and their description.
const KEY_GAP: u32 = 10;
/// Horizontal gap between a command name and its description.
const CMD_GAP: u32 = 14;

/// Draw everything into `ui`, whose view covers the client area.
pub fn frame(ui: &mut Ui, client: (u32, u32), st: &mut state::State) {
    let l = layout::compute(client.0, client.1);
    let th = theme::current();
    ui.fill(Rect::new(0, 0, client.0, client.1), th.win_bg);
    sidebar(ui, &l, st.selected);
    title(ui, &l, st);
    content(ui, &l, st);
}

/// Draw the sidebar topic list and register a hit region per topic.
fn sidebar(ui: &mut Ui, l: &layout::Layout, selected: usize) {
    let th = theme::current();
    ui.fill(l.sidebar, th.panel_bg);
    ui.fill(
        Rect::new(l.sidebar.right() - 1, 0, 1, l.sidebar.h),
        th.panel_border,
    );
    let topics = content::topics();
    for (i, topic) in topics.iter().enumerate() {
        let y = SIDEBAR_PAD + (i as u32 * (SIDEBAR_ITEM_H + SIDEBAR_GAP)) as i32;
        let w = l.sidebar.w - 2 * SIDEBAR_PAD as u32 - 1;
        let item = Rect::new(SIDEBAR_PAD, y, w, SIDEBAR_ITEM_H);
        let is_selected = i == selected;
        let look = ui.look(item, true);
        if is_selected {
            ui.blend(item, 8, theme::accent_color(), 70);
        } else if look != controls::Look::Normal {
            ui.blend(item, 8, th.label_text, 18);
        }
        let color = if is_selected {
            th.label_text
        } else {
            th.label_text_dim
        };
        let s = style(
            if is_selected { Face::UiBold } else { Face::Ui },
            LABEL_PX + 1,
            color,
        );
        let top = item.y + (item.h.saturating_sub(text::line_height(&s)) / 2) as i32;
        ui.text_fitted(item.x + 8, top, item.w.saturating_sub(16), topic.title, &s);
        ui.register(i as u32 + 1, item, HitKind::Tab, true);
    }
}

/// Draw the selected topic's title once, with the same left padding as the
/// body text (`l.content_x`).
fn title(ui: &mut Ui, l: &layout::Layout, st: &state::State) {
    let th = theme::current();
    let topics = content::topics();
    let title = topics.get(st.selected).map_or("Help", |t| t.title);
    let s = style(Face::UiBold, TITLE_PX, th.label_text);
    let top = l.title.y + (l.title.h.saturating_sub(text::line_height(&s)) / 2) as i32;
    ui.text(l.content_x, top, title, &s);
}

/// Draw the selected topic's wrapped content and the scrollbar.
/// Stores the measured content height in `st`.
fn content(ui: &mut Ui, l: &layout::Layout, st: &mut state::State) {
    st.scroll = state::clamp_scroll(st.scroll, st.content_h, l.viewport.h);
    st.view_h = l.viewport.h;
    ui.set_view(l.viewport, (0, -st.scroll));
    let th = theme::current();
    let x = l.content_x;
    let mut y = l.viewport.y + 8;
    let topics = content::topics();
    let topic = topics.get(st.selected).unwrap_or(&content::EMPTY_TOPIC);
    for slice in topic.blocks {
        for block in slice.iter() {
            y = draw_block(ui, x, l.content_w, y, block, th);
        }
    }
    st.content_h = y.saturating_sub(l.viewport.y) as u32;
    ui.set_view(l.scrollbar, (0, 0));
    ui.scrollbar(
        state::SCROLLBAR_KEY,
        l.scrollbar,
        st.content_h,
        l.viewport.h,
        st.scroll,
    );
}

/// Draw one block at `(x, y)` wrapped to `content_w`, returning the next y.
/// Keeps under the 40-line limit by delegating to per-kind helpers.
fn draw_block(
    ui: &mut Ui,
    x: i32,
    content_w: u32,
    y: i32,
    block: &Block,
    th: &crate::wm::theme::Theme,
) -> i32 {
    match block {
        Block::Heading(text) => draw_heading(ui, x, y, text, th),
        Block::Paragraph(text) => draw_paragraph(ui, x, content_w, y, text, th),
        Block::Bullet(text) => draw_bullet(ui, x, content_w, y, text, th),
        Block::KeyRow { keys, action, .. } => draw_key_row(ui, x, content_w, y, keys, action, th),
        Block::CommandRow {
            command,
            description,
        } => draw_command_row(ui, x, content_w, y, command, description, th),
    }
}

/// Draw a heading block.
fn draw_heading(ui: &mut Ui, x: i32, y: i32, text: &str, th: &crate::wm::theme::Theme) -> i32 {
    let s = style(Face::UiBold, BODY_PX + 4, th.label_text);
    ui.text(x, y, text, &s);
    y + text::line_height(&s) as i32 + HEADING_GAP as i32
}

/// Draw a wrapped paragraph block. Every line advances by `line_height` of
/// its own style.
fn draw_paragraph(
    ui: &mut Ui,
    x: i32,
    content_w: u32,
    y: i32,
    text: &str,
    th: &crate::wm::theme::Theme,
) -> i32 {
    let s = style(Face::Ui, BODY_PX, th.label_text);
    draw_wrapped(ui, x, y, x, text, content_w, &s) + BLOCK_GAP as i32
}

/// Draw a bulleted block. The bullet sits on the first line; wrapped
/// continuation lines start at `x`.
fn draw_bullet(
    ui: &mut Ui,
    x: i32,
    content_w: u32,
    y: i32,
    text: &str,
    th: &crate::wm::theme::Theme,
) -> i32 {
    let s = style(Face::Ui, BODY_PX, th.label_text);
    let bullet = "\u{2022}  ";
    let bw = text::width(bullet, &s);
    ui.text(x, y, bullet, &s);
    let wrapped = wrap_lines(text, content_w.saturating_sub(bw as u32), &s);
    let mut yy = y;
    for line in wrapped.iter() {
        ui.text(x + bw as i32, yy, line, &s);
        yy += text::line_height(&s) as i32;
    }
    yy + BLOCK_GAP as i32
}

/// Draw a keyboard-shortcut row. The first action line starts after the
/// keys; continuation lines start at `x`.
fn draw_key_row(
    ui: &mut Ui,
    x: i32,
    content_w: u32,
    y: i32,
    keys: &str,
    action: &str,
    th: &crate::wm::theme::Theme,
) -> i32 {
    let ks = style(Face::UiBold, BODY_PX, th.label_text);
    let as_ = style(Face::Ui, BODY_PX, th.label_text);
    ui.text(x, y, keys, &ks);
    let gap = text::width(keys, &ks) + KEY_GAP;
    let width = content_w.saturating_sub(gap);
    let first_line_x = x + gap as i32;
    draw_wrapped(ui, x, y, first_line_x, action, width, &as_) + BLOCK_GAP as i32
}

/// Draw a shell-command row. The first description line starts after the
/// command name; continuation lines start at `x`.
fn draw_command_row(
    ui: &mut Ui,
    x: i32,
    content_w: u32,
    y: i32,
    command: &str,
    description: &str,
    th: &crate::wm::theme::Theme,
) -> i32 {
    let cs = style(Face::UiBold, BODY_PX, th.label_text);
    let ds = style(Face::Ui, BODY_PX, th.label_text);
    ui.text(x, y, command, &cs);
    let gap = text::width(command, &cs) + CMD_GAP;
    let width = content_w.saturating_sub(gap);
    let first_line_x = x + gap as i32;
    draw_wrapped(ui, x, y, first_line_x, description, width, &ds) + BLOCK_GAP as i32
}

/// Wrap `text` to no more than `max_w` px and return the lines.
pub fn wrap_lines(text: &str, max_w: u32, style: &text::TextStyle) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if text::width(rest, style) <= max_w {
            lines.push(rest.to_string());
            break;
        }
        let mut cut = 0usize;
        for (i, c) in rest.char_indices() {
            let end = i + c.len_utf8();
            if text::width(&rest[..end], style) > max_w {
                break;
            }
            cut = end;
        }
        // Always make progress, even for a word longer than the line.
        let one_char = rest.chars().next().map_or(0, char::len_utf8);
        cut = cut.max(one_char);
        // Prefer to break at a space so words are not split.
        if cut < rest.len() {
            if let Some(sp) = rest[..cut].rfind(' ') {
                if sp > 0 {
                    cut = sp;
                }
            }
        }
        lines.push(rest[..cut].to_string());
        rest = rest[cut..].trim_start_matches(' ');
    }
    lines
}

/// Draw `text` wrapped to `width`. The first line starts at `first_line_x`,
/// every continuation line at `x`. Each line advances by `line_height` of
/// `style`.
fn draw_wrapped(
    ui: &mut Ui,
    x: i32,
    y: i32,
    first_line_x: i32,
    text: &str,
    width: u32,
    style: &text::TextStyle,
) -> i32 {
    let mut yy = y;
    for (n, line) in wrap_lines(text, width, style).iter().enumerate() {
        let line_x = if n == 0 { first_line_x } else { x };
        ui.text(line_x, yy, line, style);
        yy += text::line_height(style) as i32;
    }
    yy
}
