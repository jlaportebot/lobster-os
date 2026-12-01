//! Help application: a window documenting LobsterOS from inside it.
//!
//! The window shows a sidebar of topics on the left and the selected
//! topic's wrapped, scrollable content on the right. Open it from the
//! start menu or with the `helpapp <topic-index>` shell command.

pub mod content;
pub mod layout;
pub mod render;
pub mod state;

pub use content::EMPTY_TOPIC;
pub use content::{block_count, topic_at, topic_count};

use crate::display::fb;
use crate::wm::controls::{self, drag, scroll};
use crate::wm::hit_region::{self, Hit, HitKind};
use crate::wm::panel;
use crate::wm::scene;
use crate::wm::shortcuts;
use crate::wm::window;
use crate::wm::window_frame;

/// Title of the Help window (also the start menu entry).
pub const TITLE: &str = "Help";

/// Initialise the application.
pub fn init() {
    crate::println!("[help] Help application initialized");
}

/// Open (or focus) the Help window; returns its id.
pub fn open_window() -> u32 {
    if let Some(id) = window::find_by_title(TITLE) {
        window::focus(id);
        return id;
    }
    let screen = fb::get_info();
    let panel_h = panel::panel_height();
    let (x, y, w, h) = layout::initial_window(screen.width, screen.height, panel_h);
    window::create(x, y, w, h, TITLE).unwrap_or(0)
}

/// Open (or focus) the Help window and select `topic_index`.
/// Used by the `helpapp` shell command.
pub fn open_and_select(topic_index: usize) -> u32 {
    let count = content::topics().len();
    let st = state::get();
    st.go_to(topic_index.min(count.saturating_sub(1)));
    drop(st);
    open_window()
}

/// Render hook used by `wm::tick`.
pub fn render_help_window(fb: &crate::display::fb::FramebufferInfo) {
    let Some(win_id) = window::find_by_title(TITLE) else {
        return;
    };
    let Some(win) = window::get(win_id) else {
        return;
    };
    let focused = window::focused_id() == win_id;
    let target = scene::window_target(win_id, fb);
    let (cx, cy, cw, ch) =
        window_frame::draw_frame(&target, win_id, win.x, win.y, win.w, win.h, TITLE, focused);
    hit_region::set_handler(win_id, on_hit);
    let mut ui =
        crate::wm::controls::Ui::new(&target, win_id, (cx, cy), (cw, ch), state::controls());
    render::frame(&mut ui, (cw, ch), state::get());
    ui.finish();
}

/// Keyboard input while the Help window is focused. True when consumed.
pub fn handle_key(scancode: u8, _ch: Option<char>) -> bool {
    let st = state::get();
    let view_h = st.view_h.max(1);
    let new_scroll = match scancode {
        shortcuts::SC_UP => st.scroll - state::SCROLL_STEP,
        shortcuts::SC_DOWN => st.scroll + state::SCROLL_STEP,
        shortcuts::SC_PAGE_UP => st.scroll - view_h as i32,
        shortcuts::SC_PAGE_DOWN => st.scroll + view_h as i32,
        shortcuts::SC_HOME => 0,
        shortcuts::SC_END => i32::MAX,
        _ => return false,
    };
    st.scroll = state::clamp_scroll(new_scroll, st.content_h, view_h);
    true
}

fn on_hit(hit: &Hit) -> bool {
    window::focus(hit.win_id);
    state::controls().focus = hit.region.tag;
    state::controls().focus_visible = false;
    match hit.region.kind {
        HitKind::Tab => select_topic_by_key(hit.region.tag),
        HitKind::ScrollBar => begin_drag(state::SCROLLBAR_KEY, hit),
        _ => {}
    }
    crate::wm::dirty::mark();
    true
}

fn select_topic_by_key(key: u32) {
    if key == 0 {
        return;
    }
    let index = (key - 1) as usize;
    let topics = content::topics();
    if index < topics.len() {
        let st = state::get();
        st.go_to(index);
    }
}

fn begin_drag(key: u32, hit: &Hit) {
    let Some(track) = state::controls().track(key) else {
        return;
    };
    let grab = grab_offset(&track, hit.screen_y as i32);
    let value = track.value_at(hit.screen_x as i32, hit.screen_y as i32, grab);
    on_drag(key, value);
    drag::begin(key, track, grab, on_drag);
}

fn on_drag(_key: u32, value: u32) {
    let st = state::get();
    st.scroll = state::clamp_scroll(value as i32, st.content_h, st.view_h.max(1));
}

/// Where inside the scrollbar thumb a press landed; clicks outside the
/// thumb grab its middle so it jumps under the pointer.
fn grab_offset(track: &controls::Track, press_y: i32) -> i32 {
    match *track {
        controls::Track::Vertical {
            y,
            h,
            view_h,
            content_h,
        } => {
            let st = state::get();
            let (offset, len) = scroll::thumb(h, view_h, content_h, st.scroll);
            let top = y + offset as i32;
            if press_y >= top && press_y < top + len as i32 {
                press_y - top
            } else {
                (len / 2) as i32
            }
        }
        controls::Track::Horizontal { .. } => 0,
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::display::text::{self, Face};

    #[test]
    fn help_topics_have_content() {
        let topics = content::topics();
        assert!(!topics.is_empty());
        let mut titles: Vec<&str> = Vec::new();
        for topic in topics {
            assert!(
                content::block_count(topic) >= 3,
                "topic {:?} has fewer than 3 blocks",
                topic.title
            );
            titles.push(topic.title);
        }
        for i in 0..titles.len() {
            for j in (i + 1)..titles.len() {
                assert_ne!(titles[i], titles[j], "duplicate topic title");
            }
        }
    }

    #[test]
    fn help_shortcut_rows_match_wm_shortcuts() {
        for block in content::KEY_ROWS {
            if let content::Block::KeyRow {
                scancode,
                super_held,
                alt_held,
                ..
            } = block
            {
                assert!(
                    shortcuts::is_registered(*scancode, *super_held, *alt_held),
                    "shortcut is not handled by the window manager"
                );
            }
        }
    }

    #[test]
    fn help_command_rows_are_real_shell_commands() {
        for block in content::COMMAND_ROWS {
            if let content::Block::CommandRow { command, .. } = block {
                assert!(
                    crate::shell::is_command(command),
                    "command {:?} is not accepted by the shell dispatcher",
                    command
                );
            }
        }
    }

    #[test]
    fn help_wraps_text_to_width() {
        let s = controls::style(Face::Ui, 15, 0x000000);
        let long = "This is a long sentence that should be wrapped into several lines \
                    by the wrap function, and no single line may exceed the \
                    requested width in pixels.";
        let lines = render::wrap_lines(long, 200, &s);
        assert!(lines.len() > 1, "expected wrapping to occur");
        for line in &lines {
            assert!(
                text::width(line, &s) <= 200,
                "wrapped line wider than the pane: {:?}",
                line
            );
        }
    }

    #[test]
    fn help_scroll_clamps() {
        let st = &mut state::State::new();
        st.content_h = 1000;
        assert_eq!(state::clamp_scroll(-50, 1000, 400), 0);
        assert_eq!(state::clamp_scroll(700, 1000, 400), 600);
        assert_eq!(state::clamp_scroll(100, 1000, 400), 100);
        // Content that fits the view clamps to zero.
        assert_eq!(state::clamp_scroll(50, 300, 400), 0);
    }
}
