//! Scroll-position diagnostics for the `scrollpos` shell command.
//!
//! `scrollpos <app>` reports the live scroll offset of an open app window
//! in the view's own units, or `closed` when the app has no window on
//! screen. The offset is read from the app state captured at the last
//! render, so it lags the display by at most one frame.

use crate::wm::window;

/// Read the current scroll offset of app `name` in its own units.
///
/// Returns `None` when the app is unknown or has no open window. The
/// returned offset is in pixels for `files`, `settings`, `browser` and
/// `store`, and in lines for `terminal` (scrollback offset) and `editor`
/// (first visible line).
#[must_use]
pub fn offset_for(name: &str) -> Option<i32> {
    match name {
        "files" => {
            let _ = window::find_by_title(crate::apps::files::TITLE)?;
            crate::apps::files::state::get().map(|st| st.scroll)
        }
        "settings" => {
            let _ = window::find_by_title(crate::apps::settings::TITLE)?;
            Some(crate::apps::settings::state::get().scroll)
        }
        "browser" => {
            let _ = window::find_by_title(crate::apps::browser::TITLE)?;
            crate::apps::browser::instance().map(|b| b.scroll)
        }
        "terminal" => {
            let _ = window::find_by_title("Terminal")?;
            Some(crate::apps::terminal::get_terminal().scrollback_offset as i32)
        }
        "editor" => editor_scrollpos(),
        "store" => {
            let _ = window::find_by_title(crate::apps::app_store::TITLE)?;
            Some(crate::apps::app_store::state::get().scroll)
        }
        _ => None,
    }
}

/// Editor's first visible line. Host builds use the real editor; QEMU
/// builds use the stub, which does not track a render-time scroll offset.
#[cfg(not(feature = "qemu_raspi5b"))]
fn editor_scrollpos() -> Option<i32> {
    let _ = window::find_by_title(crate::apps::editor::APP_NAME)?;
    Some(crate::apps::editor::get_editor().top as i32)
}

#[cfg(feature = "qemu_raspi5b")]
fn editor_scrollpos() -> Option<i32> {
    None
}
