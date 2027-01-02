//! Notes — persistent sticky notes
//!
//! Each note is a text file under /sd/home/user/notes/. The window shows a
//! note list on the left and the selected note's content on the right;
//! typing edits, and content auto-saves to disk on change (write-through).

use crate::display::fb::get_info;
use crate::display::graphics as g;
use crate::wm::theme;

const NOTES_DIR: &str = "/sd/home/user/notes";
const MAX_NOTES: usize = 16;
const TITLE_MAX: usize = 24;
/// Width of the note list.
const SIDEBAR_W: u32 = 180;
/// Highest `noteN.txt` number probed.
const MAX_NOTE_FILES: usize = 64;
/// Title shown in the window bar; also used to route keys to this app.
pub const TITLE: &str = "Notes";

pub struct Notes {
    titles: [alloc::string::String; MAX_NOTES],
    count: usize,
    selected: usize,
    /// File number (`noteN.txt`) of each listed note.
    ids: [usize; MAX_NOTES],
    /// In-memory content of the selected note
    content: alloc::string::String,
    /// Why the selected note cannot be edited; nothing is saved while set.
    problem: Option<alloc::string::String>,
    loaded: bool,
    /// The user has been told that saving fails; cleared by the next success.
    save_failed: bool,
}

impl Default for Notes {
    fn default() -> Self {
        Self::new()
    }
}

impl Notes {
    pub fn new() -> Self {
        Self {
            titles: core::array::from_fn(|_| alloc::string::String::new()),
            count: 0,
            selected: 0,
            ids: [0; MAX_NOTES],
            content: alloc::string::String::new(),
            problem: None,
            loaded: false,
            save_failed: false,
        }
    }

    /// Scan the notes directory (creating it if absent).
    pub fn refresh(&mut self) {
        self.count = 0;
        self.loaded = true;
        // Only create the directory if it truly doesn't exist on disk —
        // resolving first triggers lazy expansion so we don't duplicate
        // the VFS node (a second 'notes' node would get its own ext2 dir).
        if crate::vfs::api::resolve_path(NOTES_DIR).is_err() {
            let _ = crate::vfs::api::create_dir(NOTES_DIR);
        }
        for id in 0..MAX_NOTE_FILES {
            if self.count >= MAX_NOTES {
                break;
            }
            let title = match load_note(id) {
                Ok(Some(text)) => title_of(&text),
                Ok(None) => continue,
                Err(_) => alloc::format!("note{id} (unreadable)"),
            };
            self.titles[self.count] = title;
            self.ids[self.count] = id;
            self.count += 1;
        }
    }

    fn note_path(id: usize) -> alloc::string::String {
        alloc::format!("{}/note{}.txt", NOTES_DIR, id)
    }

    pub fn select(&mut self, idx: usize) {
        if idx >= self.count {
            return;
        }
        self.selected = idx;
        let id = self.ids[idx];
        (self.content, self.problem) = match load_note(id) {
            Ok(text) => (text.unwrap_or_default(), None),
            Err(why) => {
                let message = alloc::format!("note{id}.txt: {why}");
                crate::wm::notifications::error(TITLE, &message);
                (alloc::string::String::new(), Some(message))
            }
        };
    }

    /// Whether the selected note was read and may be changed and saved.
    fn can_edit(&self) -> bool {
        self.count > 0 && self.problem.is_none()
    }

    /// Insert a character into the selected note + persist.
    pub fn type_char(&mut self, c: char) {
        if !self.can_edit() {
            return;
        }
        match c {
            '\n' => self.content.push('\n'),
            '\u{8}' => {
                self.content.pop();
            }
            _ => self.content.push(c),
        }
        self.save_selected();
    }

    /// Persist `content` as the selected note and refresh its tab title.
    fn save_selected(&mut self) {
        if !self.can_edit() {
            return;
        }
        let path = Self::note_path(self.ids[self.selected]);
        let content = core::mem::take(&mut self.content);
        if self.write_note(&path, content.as_bytes()) {
            crate::println!("[notes] saved {} bytes to {}", content.len(), path);
        }
        self.content = content;
        self.titles[self.selected] = title_of(&self.content);
    }

    /// Write a note file. Saving happens per keystroke, so a failure is
    /// reported once until a write succeeds again.
    fn write_note(&mut self, path: &str, data: &[u8]) -> bool {
        let result = crate::vfs::api::write_file(path, data);
        if let Err(err) = &result {
            if !self.save_failed {
                crate::apps::save::report_failure("Notes", path, err);
            }
        }
        self.save_failed = result.is_err();
        !self.save_failed
    }

    pub fn new_note(&mut self) {
        if self.count >= MAX_NOTES {
            return;
        }
        // Find a free filename
        for id in 0..MAX_NOTE_FILES {
            if matches!(load_note(id), Ok(None)) {
                let path = Self::note_path(id);
                self.write_note(&path, b"New note\n");
                self.refresh();
                if let Some(idx) = self.ids[..self.count].iter().position(|&n| n == id) {
                    self.select(idx);
                }
                return;
            }
        }
    }

    /// Render into the Notes window client area.
    pub fn render(&self, cx: u32, cy: u32, cw: u32, ch: u32) {
        let fb = match get_info_nonzero() {
            Some(fb) => fb,
            None => return,
        };
        self.render_sidebar(&fb, cx, cy, ch);
        self.render_body(&fb, cx + SIDEBAR_W, cy, cw.saturating_sub(SIDEBAR_W), ch);
    }

    /// Note list and the "+ New note" button.
    fn render_sidebar(&self, fb: &crate::display::fb::FramebufferInfo, cx: u32, cy: u32, ch: u32) {
        let theme = theme::current();
        let side_w = SIDEBAR_W;
        g::draw_rect(fb, cx, cy, side_w, ch, theme.menu_bg);
        g::draw_text(fb, cx + 8, cy + 6, "Notes", theme.label_text, theme.menu_bg);
        g::draw_rect(fb, cx + 4, cy + 22, side_w - 8, 1, theme.menu_border);

        let mut ny = cy + 30;
        for i in 0..self.count {
            let sel = i == self.selected;
            let bg = if sel {
                theme.menu_item_hover
            } else {
                theme.menu_bg
            };
            g::fill_rounded_rect(fb, cx + 4, ny, side_w - 8, 22, 4, bg);
            let max_title_w = side_w.saturating_sub(20);
            let title_style = crate::display::text::TextStyle {
                face: crate::display::text::Face::Ui,
                size: 13,
                color: if sel {
                    theme.label_text
                } else {
                    theme.label_text_dim
                },
            };
            crate::display::text::draw_fitted(
                fb,
                cx + 10,
                ny + 4,
                max_title_w,
                &self.titles[i],
                &title_style,
            );
            ny += 26;
        }

        render_new_button(fb, cx, cy + ch.saturating_sub(30));
    }

    /// The selected note, or why it cannot be shown.
    fn render_body(
        &self,
        fb: &crate::display::fb::FramebufferInfo,
        main_x: u32,
        cy: u32,
        main_w: u32,
        ch: u32,
    ) {
        let theme = theme::current();
        g::draw_rect(fb, main_x, cy, main_w, ch, theme.win_bg);
        g::draw_rect(fb, main_x, cy, 1, ch, theme.menu_border);

        // Wrap-free simple line render with 12 px left/right margins.
        let char_h = 16u32;
        let rows = (ch.saturating_sub(8) / char_h) as usize;
        let cols = (main_w.saturating_sub(24) / 8) as usize;
        let body = self.problem.as_deref().unwrap_or(&self.content);
        for (i, line) in body.lines().take(rows).enumerate() {
            let text: alloc::string::String = line.chars().take(cols).collect();
            g::draw_text(
                fb,
                main_x + 12,
                cy + 4 + i as u32 * char_h,
                &text,
                theme.label_text,
                theme.win_bg,
            );
        }
    }
}

/// The "+ New note" button at the bottom of the sidebar.
fn render_new_button(fb: &crate::display::fb::FramebufferInfo, cx: u32, new_y: u32) {
    let theme = theme::current();
    let side_w = SIDEBAR_W;
    g::fill_rounded_rect(fb, cx + 8, new_y, side_w - 16, 22, 6, theme.btn_bg);
    g::draw_text(
        fb,
        cx + 14,
        new_y + 4,
        "+ New note",
        theme.btn_text,
        theme.btn_bg,
    );
}

/// A note's text; `Ok(None)` when the file does not exist.
fn load_note(id: usize) -> Result<Option<alloc::string::String>, alloc::string::String> {
    let data = crate::apps::load::read_for_edit(&Notes::note_path(id))
        .map_err(|err| alloc::format!("cannot read file: {err}"))?;
    data.map(alloc::string::String::from_utf8)
        .transpose()
        .map_err(|_| alloc::string::String::from("not a UTF-8 text file"))
}

/// First line of a note, shortened for the sidebar.
fn title_of(text: &str) -> alloc::string::String {
    text.lines()
        .next()
        .unwrap_or("untitled")
        .chars()
        .take(TITLE_MAX)
        .collect()
}

fn get_info_nonzero() -> Option<crate::display::fb::FramebufferInfo> {
    let fb = get_info();
    if fb.width == 0 {
        None
    } else {
        Some(fb)
    }
}

static mut INSTANCE: Option<Notes> = None;

pub fn init() {
    unsafe {
        if INSTANCE.is_none() {
            let mut n = Notes::new();
            n.refresh();
            if n.count == 0 {
                n.new_note();
                n.select(0);
            } else {
                n.select(0);
            }
            INSTANCE = Some(n);
        }
    }
    crate::println!("[notes] Notes app initialized");
}

pub fn render_to_windows(fb: &crate::display::fb::FramebufferInfo) {
    let Some(win_id) = crate::wm::window::find_by_title("Notes") else {
        return;
    };
    let Some((x, y, w, h)) = crate::wm::window::get_info(win_id) else {
        return;
    };
    let focused = crate::wm::window::focused_id() == win_id;
    let fb = &crate::wm::scene::window_target(win_id, fb);
    let (cx, cy, cw, ch) =
        crate::wm::window_frame::draw_frame(fb, win_id, x, y, w, h, "Notes", focused);
    unsafe {
        if let Some(n) = INSTANCE.as_ref() {
            n.render(cx, cy, cw, ch);
        }
    }
}

/// Type into the selected note (automation + future keyboard routing).
pub fn type_char(c: char) {
    unsafe {
        if let Some(n) = INSTANCE.as_mut() {
            n.type_char(c);
        }
    }
}

pub fn new_note() {
    unsafe {
        if let Some(n) = INSTANCE.as_mut() {
            n.new_note();
        }
    }
}

pub fn note_count() -> usize {
    unsafe { INSTANCE.as_ref().map(|n| n.count).unwrap_or(0) }
}

/// Return the focused Notes instance, if any.
pub fn instance() -> Option<&'static mut Notes> {
    unsafe { INSTANCE.as_mut() }
}

/// Handle a keypress in the focused Notes window. Returns true when consumed.
pub fn handle_key(scancode: u8, ch: Option<char>) -> bool {
    let Some(note) = instance() else {
        return false;
    };
    if !note.can_edit() {
        return false;
    }
    if crate::usb::hid::ctrl_held() {
        let shift = crate::usb::hid::shift_held();
        if let Some(action) = crate::wm::clipboard::edit_shortcut(scancode, true, shift) {
            note.apply_clipboard(action);
            return true;
        }
    }
    note.text_key(scancode, ch)
}

impl Notes {
    /// Ctrl+C / Ctrl+X / Ctrl+V / Ctrl+A on the note content, shared with
    /// every other text field through `wm::clipboard`. Notes has no caret or
    /// selection model, so the whole content is the implicit selection and
    /// the cursor is implicitly at the end of the text.
    fn apply_clipboard(&mut self, action: crate::wm::clipboard::ClipAction) {
        use crate::wm::clipboard::{self, ClipAction};
        match action {
            ClipAction::Copy => clipboard::set_text(&self.content),
            ClipAction::Cut => {
                clipboard::set_text(&self.content);
                self.content.clear();
            }
            ClipAction::Paste => {
                if let Some(clip) = clipboard::text() {
                    self.content.push_str(&clip);
                }
            }
            // Copy and Cut already cover the whole content.
            ClipAction::SelectAll => {}
        }
        self.save_selected();
    }

    /// Backspace or a typed character; other keys are not consumed.
    fn text_key(&mut self, scancode: u8, ch: Option<char>) -> bool {
        const SC_BACKSPACE: u8 = 0x0E;
        match (scancode, ch) {
            (SC_BACKSPACE, _) => {
                if self.content.pop().is_some() {
                    self.save_selected();
                }
                true
            }
            (_, Some(c)) if c == '\n' || c.is_ascii_graphic() || c == ' ' => {
                self.content.push(c);
                self.save_selected();
                true
            }
            _ => false,
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn typing_never_overwrites_a_note_that_is_not_text() {
        let _guard = crate::test_support::serial_guard();
        crate::vfs::api::init();
        for dir in ["/sd", "/sd/home", "/sd/home/user", NOTES_DIR] {
            crate::vfs::api::create_dir(dir).unwrap();
        }
        let path = Notes::note_path(3);
        crate::vfs::api::write_file(&path, &[0xff, 0xfe, 0x80]).unwrap();
        let mut notes = Notes::new();
        notes.refresh();
        notes.select(0);
        notes.type_char('x');
        notes.new_note();
        assert_eq!(
            crate::vfs::api::read_file(&path).unwrap(),
            [0xff, 0xfe, 0x80]
        );
        assert!(notes.problem.is_none(), "the new note is editable");
        notes.select(1);
        assert!(notes.problem.is_some());
    }

    #[test]
    fn a_failed_save_is_shown_to_the_user() {
        let _guard = crate::test_support::serial_guard();
        crate::vfs::api::init();
        for dir in ["/sd", "/sd/home", "/sd/home/user", NOTES_DIR] {
            crate::vfs::api::create_dir(dir).unwrap();
        }
        let path = Notes::note_path(0);
        crate::vfs::api::write_file(&path, b"kept").unwrap();
        let mut notes = Notes::new();
        notes.refresh();
        notes.select(0);
        crate::vfs::api::remove(&path).unwrap();
        crate::vfs::api::remove(NOTES_DIR).unwrap();
        let before = crate::wm::notifications::total_posted();
        notes.type_char('x');
        notes.type_char('y');
        assert_eq!(crate::wm::notifications::total_posted(), before + 1);
        crate::vfs::api::create_dir(NOTES_DIR).unwrap();
        notes.type_char('z');
        crate::vfs::api::remove(&path).unwrap();
        crate::vfs::api::remove(NOTES_DIR).unwrap();
        notes.type_char('w');
        assert_eq!(crate::wm::notifications::total_posted(), before + 2);
    }
}

fn unsaved() -> alloc::vec::Vec<alloc::string::String> {
    match instance().filter(|notes| notes.save_failed) {
        Some(notes) => alloc::vec![notes.titles[notes.selected].clone()],
        None => alloc::vec::Vec::new(),
    }
}

fn save_again() -> Result<(), alloc::string::String> {
    let Some(notes) = instance() else {
        return Ok(());
    };
    notes.save_selected();
    match notes.save_failed {
        true => Err("the note could not be written".into()),
        false => Ok(()),
    }
}

fn discard() {
    if let Some(notes) = instance() {
        notes.save_failed = false;
        notes.refresh();
    }
}

/// Notes saves as you type; it has unsaved work only when that failed.
pub const DOCUMENT: crate::wm::close_guard::Document = crate::wm::close_guard::Document {
    title: TITLE,
    unsaved,
    save: save_again,
    discard,
};
