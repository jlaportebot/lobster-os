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
        }
    }

    /// Scan the notes directory (creating it if absent).
    pub fn refresh(&mut self) {
        self.count = 0;
        self.loaded = true;
        // Only create the directory if it truly doesn't exist on disk —
        // resolving first triggers lazy expansion so we don't duplicate
        // the VFS node (a second 'notes' node would get its own ext2 dir).
        if crate::fs::vfs::resolve_path(NOTES_DIR).is_err() {
            let _ = crate::fs::vfs::create_dir(NOTES_DIR);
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
        match crate::fs::vfs::write_file(&path, self.content.as_bytes()) {
            Ok(n) => crate::println!("[notes] saved {} bytes to {}", n, path),
            Err(e) => crate::println!("[notes] save {} failed: {:?}", path, e),
        }
        self.titles[self.selected] = title_of(&self.content);
    }

    pub fn new_note(&mut self) {
        if self.count >= MAX_NOTES {
            return;
        }
        // Find a free filename
        for id in 0..MAX_NOTE_FILES {
            if matches!(load_note(id), Ok(None)) {
                let path = Self::note_path(id);
                let _ = crate::fs::vfs::write_file(&path, b"New note\n");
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
        let theme = theme::current();

        // Sidebar: note list
        let side_w = 180u32;
        g::draw_rect(&fb, cx, cy, side_w, ch, theme.menu_bg);
        g::draw_text(
            &fb,
            cx + 8,
            cy + 6,
            "Notes",
            theme.label_text,
            theme.menu_bg,
        );
        g::draw_rect(&fb, cx + 4, cy + 22, side_w - 8, 1, theme.menu_border);

        let mut ny = cy + 30;
        for i in 0..self.count {
            let sel = i == self.selected;
            let bg = if sel {
                theme.menu_item_hover
            } else {
                theme.menu_bg
            };
            g::fill_rounded_rect(&fb, cx + 4, ny, side_w - 8, 22, 4, bg);
            g::draw_text(
                &fb,
                cx + 10,
                ny + 4,
                &self.titles[i],
                if sel {
                    theme.label_text
                } else {
                    theme.label_text_dim
                },
                bg,
            );
            ny += 26;
        }

        // "+ New" button at sidebar bottom
        let new_y = cy + ch.saturating_sub(30);
        g::fill_rounded_rect(&fb, cx + 8, new_y, side_w - 16, 22, 6, theme.btn_bg);
        g::draw_text(
            &fb,
            cx + 14,
            new_y + 4,
            "+ New note",
            theme.btn_text,
            theme.btn_bg,
        );

        // Content area
        let main_x = cx + side_w;
        let main_w = cw.saturating_sub(side_w);
        g::draw_rect(&fb, main_x, cy, main_w, ch, 0xFFFFF8E7);
        g::draw_rect(&fb, main_x, cy, 1, ch, theme.menu_border);

        // Wrap-free simple line render
        let char_h = 16u32;
        let rows = (ch / char_h) as usize;
        let cols = (main_w / 8 - 2) as usize;
        let body = self.problem.as_deref().unwrap_or(&self.content);
        for (i, line) in body.lines().take(rows).enumerate() {
            let text: alloc::string::String = line.chars().take(cols).collect();
            g::draw_text(
                &fb,
                main_x + 10,
                cy + 4 + i as u32 * char_h,
                &text,
                0xFF3B3020,
                0xFFFFF8E7,
            );
        }
    }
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

#[cfg(feature = "qemu_raspi5b")]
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
    let ctrl = crate::usb::hid::ctrl_held();
    // Ctrl+C / Ctrl+X / Ctrl+V / Ctrl+A on the note content, shared with
    // every other text field through wm::clipboard. Notes has no caret or
    // selection model, so the whole content is the implicit selection and
    // the cursor is implicitly at the end of the text.
    if ctrl {
        if let Some(action) =
            crate::wm::clipboard::edit_shortcut(scancode, true, crate::usb::hid::shift_held())
        {
            match action {
                crate::wm::clipboard::ClipAction::Copy => {
                    crate::wm::clipboard::set_text(&note.content);
                }
                crate::wm::clipboard::ClipAction::Cut => {
                    crate::wm::clipboard::set_text(&note.content);
                    note.content.clear();
                }
                crate::wm::clipboard::ClipAction::Paste => {
                    if let Some(clip) = crate::wm::clipboard::text() {
                        note.content.push_str(&clip);
                    }
                }
                crate::wm::clipboard::ClipAction::SelectAll => {
                    // Whole content is the implicit selection; Copy/Cut
                    // above already cover it.
                }
            }
            note.save_selected();
            return true;
        }
    }
    const SC_BACKSPACE: u8 = 0x0E;
    match (scancode, ch) {
        (SC_BACKSPACE, _) => {
            if !note.content.is_empty() {
                note.content.pop();
                note.save_selected();
            }
            true
        }
        (_, Some(c)) if c == '\n' || c.is_ascii_graphic() || c == ' ' => {
            note.content.push(c);
            note.save_selected();
            true
        }
        _ => false,
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn typing_never_overwrites_a_note_that_is_not_text() {
        let _guard = crate::test_support::serial_guard();
        crate::fs::vfs::init();
        for dir in ["/sd", "/sd/home", "/sd/home/user", NOTES_DIR] {
            crate::fs::vfs::create_dir(dir).unwrap();
        }
        let path = Notes::note_path(3);
        crate::fs::vfs::write_file(&path, &[0xff, 0xfe, 0x80]).unwrap();
        let mut notes = Notes::new();
        notes.refresh();
        notes.select(0);
        notes.type_char('x');
        notes.new_note();
        assert_eq!(
            crate::fs::vfs::read_file(&path).unwrap(),
            [0xff, 0xfe, 0x80]
        );
        assert!(notes.problem.is_none(), "the new note is editable");
        notes.select(1);
        assert!(notes.problem.is_some());
    }
}
