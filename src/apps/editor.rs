//! Text Editor for LobsterOS

#[cfg(not(feature = "qemu_raspi5b"))]
mod editor_impl {
    use crate::println;
    use crate::wm::widget::TextInput;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;

    /// Simple text editor with gap buffer and undo/redo
    pub struct Editor {
        pub buffer: Vec<String>,
        pub cursor_x: usize,
        pub cursor_y: usize,
        pub filename: Option<String>,
        pub modified: bool,
        pub text_input: TextInput,
        /// Undo stack: each entry is (buffer, cursor_x, cursor_y, modified)
        undo_stack: Vec<(Vec<String>, usize, usize, bool)>,
        /// Redo stack
        redo_stack: Vec<(Vec<String>, usize, usize, bool)>,
        /// Max undo history size
        max_undo: usize,
        /// First visible line (render-time vertical scroll)
        pub top: usize,
        /// Number of text rows visible in the last frame (render-time).
        pub view_rows: usize,
    }

    impl Editor {
        pub fn new() -> Self {
            Self {
                buffer: Vec::new(),
                cursor_x: 0,
                cursor_y: 0,
                filename: None,
                modified: false,
                text_input: TextInput::ZERO,
                undo_stack: Vec::new(),
                redo_stack: Vec::new(),
                max_undo: 100,
                top: 0,
                view_rows: 0,
            }
        }

        /// Save current state to undo stack
        fn save_undo(&mut self) {
            if self.undo_stack.len() >= self.max_undo {
                self.undo_stack.remove(0);
            }
            self.undo_stack.push((
                self.buffer.clone(),
                self.cursor_x,
                self.cursor_y,
                self.modified,
            ));
            // Clear redo stack on new action
            self.redo_stack.clear();
        }

        /// Create a new empty file
        pub fn new_file(&mut self) {
            self.save_undo();
            self.buffer.clear();
            self.buffer.push(String::new());
            self.cursor_x = 0;
            self.cursor_y = 0;
            self.filename = None;
            self.modified = false;
        }

        /// Open a file
        pub fn open(&mut self, path: &str) -> Result<(), &'static str> {
            use crate::fs::vfs::read_file;
            let content = read_file(path).map_err(|_| "Failed to read file")?;
            let content_str = core::str::from_utf8(&content).map_err(|_| "Invalid UTF-8")?;

            self.save_undo();
            self.buffer.clear();
            for line in content_str.lines() {
                self.buffer.push(line.to_string());
            }

            self.cursor_x = 0;
            self.cursor_y = 0;
            self.filename = Some(path.to_string());
            self.modified = false;
            Ok(())
        }

        /// Save the current file
        pub fn save(&mut self) -> Result<(), &'static str> {
            let path = self.filename.as_ref().ok_or("No filename")?;

            let content = self.buffer.join("\n");
            // Write to file using VFS
            use crate::fs::vfs::{create, open, write};
            let _ = create(path);
            let fd = match open(path, 1) {
                // O_WRONLY
                Ok(fd) => fd,
                Err(_) => return Err("Failed to open file for writing"),
            };
            if write(fd, content.as_bytes()).is_err() {
                return Err("write failed");
            }
            self.modified = false;
            Ok(())
        }

        /// Save as a new file
        pub fn save_as(&mut self, path: &str) -> Result<(), &'static str> {
            self.filename = Some(path.to_string());
            self.save()
        }

        /// Undo last change
        pub fn undo(&mut self) -> bool {
            if let Some(state) = self.undo_stack.pop() {
                self.redo_stack.push((
                    self.buffer.clone(),
                    self.cursor_x,
                    self.cursor_y,
                    self.modified,
                ));
                self.buffer = state.0;
                self.cursor_x = state.1;
                self.cursor_y = state.2;
                self.modified = state.3;
                true
            } else {
                false
            }
        }

        /// Redo last undone change
        pub fn redo(&mut self) -> bool {
            if let Some(state) = self.redo_stack.pop() {
                self.undo_stack.push((
                    self.buffer.clone(),
                    self.cursor_x,
                    self.cursor_y,
                    self.modified,
                ));
                self.buffer = state.0;
                self.cursor_x = state.1;
                self.cursor_y = state.2;
                self.modified = state.3;
                true
            } else {
                false
            }
        }

        /// Insert a character at cursor position
        pub fn insert_char(&mut self, c: char) {
            self.save_undo();
            if self.cursor_y >= self.buffer.len() {
                self.buffer.push(String::new());
            }
            self.buffer[self.cursor_y].insert(self.cursor_x, c);
            self.cursor_x += 1;
            self.modified = true;
        }

        /// Delete character before cursor (backspace)
        pub fn backspace(&mut self) {
            self.save_undo();
            if self.cursor_x > 0 {
                self.buffer[self.cursor_y].remove(self.cursor_x - 1);
                self.cursor_x -= 1;
                self.modified = true;
            } else if self.cursor_y > 0 {
                // Join with previous line
                let prev_len = self.buffer[self.cursor_y - 1].len();
                let current_line = self.buffer.remove(self.cursor_y);
                self.buffer[self.cursor_y - 1].push_str(&current_line);
                self.cursor_y -= 1;
                self.cursor_x = prev_len;
                self.modified = true;
            }
        }

        /// Insert newline
        pub fn newline(&mut self) {
            self.save_undo();
            if self.cursor_y >= self.buffer.len() {
                self.buffer.push(String::new());
                self.cursor_y += 1;
                self.cursor_x = 0;
                return;
            }

            let current = &self.buffer[self.cursor_y];
            let rest = current[self.cursor_x..].to_string();
            self.buffer[self.cursor_y].truncate(self.cursor_x);
            self.buffer.insert(self.cursor_y + 1, rest);
            self.cursor_y += 1;
            self.cursor_x = 0;
            self.modified = true;
        }

        /// Move cursor up
        pub fn move_up(&mut self) {
            if self.cursor_y > 0 {
                self.cursor_y -= 1;
                self.cursor_x = self.cursor_x.min(self.buffer[self.cursor_y].len());
            }
        }

        /// Move cursor down
        pub fn move_down(&mut self) {
            if self.cursor_y + 1 < self.buffer.len() {
                self.cursor_y += 1;
                self.cursor_x = self.cursor_x.min(self.buffer[self.cursor_y].len());
            }
        }

        /// Move cursor left
        pub fn move_left(&mut self) {
            if self.cursor_x > 0 {
                self.cursor_x -= 1;
            } else if self.cursor_y > 0 {
                self.cursor_y -= 1;
                self.cursor_x = self.buffer[self.cursor_y].len();
            }
        }

        /// Move cursor right
        pub fn move_right(&mut self) {
            if self.cursor_x < self.buffer[self.cursor_y].len() {
                self.cursor_x += 1;
            } else if self.cursor_y + 1 < self.buffer.len() {
                self.cursor_y += 1;
                self.cursor_x = 0;
            }
        }

        /// Get current line
        pub fn current_line(&self) -> &str {
            if self.cursor_y < self.buffer.len() {
                &self.buffer[self.cursor_y]
            } else {
                ""
            }
        }

        /// Copy the current line to the system clipboard.
        pub fn copy_current_line(&self) {
            crate::wm::clipboard::set_text(self.current_line());
        }

        /// Cut the current line: copy it to the system clipboard, then remove
        /// it from the buffer (or clear the only remaining line).
        pub fn cut_current_line(&mut self) {
            crate::wm::clipboard::set_text(self.current_line());
            if self.buffer.len() > 1 {
                self.buffer.remove(self.cursor_y);
                self.cursor_x = 0;
                self.cursor_y = self.cursor_y.min(self.buffer.len() - 1);
            } else {
                self.buffer[0].clear();
                self.cursor_x = 0;
            }
            self.modified = true;
        }

        /// Paste clipboard contents at the cursor, keeping newlines (each
        /// newline starts a new editor line; carriage returns are ignored).
        pub fn paste_clipboard(&mut self) {
            let Some(text) = crate::wm::clipboard::text() else {
                return;
            };
            for ch in text.chars() {
                if ch == '\r' {
                    continue;
                }
                if ch == '\n' {
                    self.newline();
                } else {
                    self.insert_char(ch);
                }
            }
        }

        /// Get all text as single string
        pub fn get_text(&self) -> String {
            self.buffer.join("\n")
        }

        /// Scroll `delta_lines` lines (negative = down). `top` is clamped
        /// to 0..=buffer.len()-view_rows so it never runs past the end.
        pub fn scroll_lines(&mut self, delta_lines: i32) {
            let max = self.buffer.len().saturating_sub(self.view_rows) as i32;
            let new_top = if delta_lines >= 0 {
                (self.top as i32 + delta_lines).min(max)
            } else {
                (self.top as i32 + delta_lines).max(0)
            };
            self.top = new_top.clamp(0, max) as usize;
        }

        /// Simple syntax highlighting for Rust
        pub fn highlight_line(&self, line: &str) -> Vec<(usize, usize, &'static str)> {
            let mut spans = Vec::new();
            let mut i = 0;
            let chars: Vec<char> = line.chars().collect();

            while i < chars.len() {
                let ch = chars[i];

                // Comments
                if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
                    spans.push((i, line.len(), "comment"));
                    break;
                }

                // Strings
                if ch == '"' {
                    let start = i;
                    i += 1;
                    while i < chars.len() {
                        if chars[i] == '"' && (i == 0 || chars[i - 1] != '\\') {
                            i += 1;
                            break;
                        }
                        i += 1;
                    }
                    spans.push((start, i, "string"));
                    continue;
                }

                // Characters
                if ch == '\'' {
                    let start = i;
                    i += 1;
                    while i < chars.len() {
                        if chars[i] == '\'' && (i == 0 || chars[i - 1] != '\\') {
                            i += 1;
                            break;
                        }
                        i += 1;
                    }
                    spans.push((start, i, "char"));
                    continue;
                }

                // Keywords
                if ch.is_alphabetic() || ch == '_' {
                    let start = i;
                    while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                        i += 1;
                    }
                    let word = &line[start..i];
                    let color = match word {
                        "fn" | "let" | "mut" | "const" | "if" | "else" | "while" | "for"
                        | "loop" | "match" | "return" | "break" | "continue" | "struct"
                        | "enum" | "impl" | "trait" | "type" | "mod" | "use" | "pub" | "crate"
                        | "super" | "self" | "async" | "await" | "unsafe" | "ref" | "move"
                        | "box" | "dyn" => "keyword",
                        "true" | "false" | "None" | "Some" | "Ok" | "Err" => "literal",
                        _ => "identifier",
                    };
                    spans.push((start, i, color));
                    continue;
                }

                // Numbers
                if ch.is_ascii_digit() {
                    let start = i;
                    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                        i += 1;
                    }
                    spans.push((start, i, "number"));
                    continue;
                }

                // Operators and punctuation
                if "+-*/%=<>!&|^~.,;:()[]{}".contains(ch) {
                    spans.push((i, i + 1, "operator"));
                    i += 1;
                    continue;
                }

                i += 1;
            }

            spans
        }
    }

    impl Default for Editor {
        fn default() -> Self {
            Self::new()
        }
    }

    /// Window title used when the editor is opened as a window.
    pub const APP_NAME: &str = "Editor";

    /// Global editor instance
    static mut EDITOR: Editor = Editor {
        buffer: Vec::new(),
        cursor_x: 0,
        cursor_y: 0,
        filename: None,
        modified: false,
        text_input: crate::wm::widget::TextInput::ZERO,
        undo_stack: Vec::new(),
        redo_stack: Vec::new(),
        max_undo: 100,
        top: 0,
        view_rows: 0,
    };

    /// Initialize the editor
    pub fn init() {
        unsafe {
            EDITOR = Editor::new();
        }
        println!("[editor] Text editor initialized");
    }

    /// Get the global editor instance
    pub fn get_editor() -> &'static mut Editor {
        unsafe { &mut EDITOR }
    }
}

#[cfg(not(feature = "qemu_raspi5b"))]
pub use editor_impl::*;

/// The editor that ships (QEMU build). Also compiled for host tests.
#[cfg(any(feature = "qemu_raspi5b", test))]
mod editor_stub {
    use crate::fs::vfs::VfsError;
    use alloc::string::String;
    use alloc::vec::Vec;

    /// Why a file was not opened for editing.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum OpenError {
        /// The file exists (or may exist) but could not be read.
        Read(VfsError),
        /// The content is not UTF-8, so saving it would destroy it.
        NotText,
        /// Every tab already holds a document.
        NoFreeTab,
        /// The window manager has no room for the Editor window.
        NoWindow,
    }

    impl core::fmt::Display for OpenError {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            match self {
                OpenError::Read(err) => write!(f, "cannot read file: {err}"),
                OpenError::NotText => write!(f, "not a UTF-8 text file"),
                OpenError::NoFreeTab => write!(f, "all editor tabs are in use"),
                OpenError::NoWindow => write!(f, "no free window"),
            }
        }
    }

    /// Real file-backed text editor for QEMU builds: loads/saves through the
    /// VFS (which persists to the ext2 /sd disk), renders with line numbers,
    /// cursor, and a modified-indicator in the status bar.
    pub struct Editor {
        pub buffer: Vec<String>,
        pub cursor_x: usize,
        pub cursor_y: usize,
        pub filename: Option<String>,
        pub modified: bool,
        /// First visible line (render-time vertical scroll)
        pub top: usize,
        /// Number of text rows visible in the last frame (render-time).
        pub view_rows: usize,
    }

    impl Editor {
        pub fn new() -> Self {
            Self {
                buffer: Vec::new(),
                cursor_x: 0,
                cursor_y: 0,
                filename: None,
                modified: false,
                top: 0,
                view_rows: 0,
            }
        }
        pub fn new_file(&mut self) {
            self.buffer.clear();
            self.buffer.push(String::new());
            self.cursor_x = 0;
            self.cursor_y = 0;
            self.filename = None;
            self.modified = false;
            self.top = 0;
        }

        /// Copy the current line to the system clipboard.
        pub fn copy_current_line(&self) {
            crate::wm::clipboard::set_text(self.current_line());
        }

        /// Cut the current line: copy it to the system clipboard, then remove
        /// it from the buffer (or clear the only remaining line).
        pub fn cut_current_line(&mut self) {
            crate::wm::clipboard::set_text(self.current_line());
            if self.buffer.len() > 1 {
                self.buffer.remove(self.cursor_y);
                self.cursor_x = 0;
                self.cursor_y = self.cursor_y.min(self.buffer.len() - 1);
            } else {
                self.buffer[0].clear();
                self.cursor_x = 0;
            }
            self.modified = true;
        }

        /// Paste clipboard contents at the cursor, keeping newlines (each
        /// newline starts a new editor line; carriage returns are ignored).
        pub fn paste_clipboard(&mut self) {
            let Some(text) = crate::wm::clipboard::text() else {
                return;
            };
            for ch in text.chars() {
                if ch == '\r' {
                    continue;
                }
                if ch == '\n' {
                    self.newline();
                } else {
                    self.insert_char(ch);
                }
            }
        }

        /// Scroll `delta_lines` lines (negative = down). `top` is clamped
        /// to 0..=buffer.len()-view_rows so it never runs past the end.
        pub fn scroll_lines(&mut self, delta_lines: i32) {
            let max = self.buffer.len().saturating_sub(self.view_rows) as i32;
            let new_top = if delta_lines >= 0 {
                (self.top as i32 + delta_lines).min(max)
            } else {
                (self.top as i32 + delta_lines).max(0)
            };
            self.top = new_top.clamp(0, max) as usize;
        }
        /// Load `path` into this buffer. A path that does not exist gives an
        /// empty buffer bound to it, so that saving creates the file.
        ///
        /// # Errors
        /// The file exists but cannot be edited; the buffer is untouched.
        pub fn open(&mut self, path: &str) -> Result<(), OpenError> {
            let data = crate::apps::load::read_for_edit(path).map_err(OpenError::Read)?;
            let text =
                String::from_utf8(data.unwrap_or_default()).map_err(|_| OpenError::NotText)?;
            self.buffer = text.lines().map(String::from).collect();
            if self.buffer.is_empty() {
                self.buffer.push(String::new());
            }
            self.filename = Some(String::from(path));
            self.cursor_x = 0;
            self.cursor_y = 0;
            self.modified = false;
            self.top = 0;
            Ok(())
        }
        pub fn save(&mut self) -> Result<(), &'static str> {
            let path = self.filename.clone().ok_or("no filename")?;
            self.save_as(&path)
        }
        pub fn save_as(&mut self, path: &str) -> Result<(), &'static str> {
            let mut body = String::new();
            for (i, line) in self.buffer.iter().enumerate() {
                body.push_str(line);
                if i + 1 < self.buffer.len() {
                    body.push('\n');
                }
            }
            crate::fs::vfs::write_file(path, body.as_bytes()).map_err(|_| "write failed")?;
            self.filename = Some(String::from(path));
            self.modified = false;
            crate::wm::notifications::success("Editor", &alloc::format!("Saved {}", path));
            Ok(())
        }
        pub fn insert_char(&mut self, c: char) {
            if self.cursor_y >= self.buffer.len() {
                self.buffer.push(String::new());
            }
            let line = &mut self.buffer[self.cursor_y];
            let byte_idx = line
                .char_indices()
                .nth(self.cursor_x)
                .map(|(i, _)| i)
                .unwrap_or(line.len());
            line.insert(byte_idx, c);
            self.cursor_x += 1;
            self.modified = true;
        }
        pub fn backspace(&mut self) {
            if self.cursor_y < self.buffer.len() {
                let line = &mut self.buffer[self.cursor_y];
                if self.cursor_x > 0 {
                    let byte_idx = line
                        .char_indices()
                        .nth(self.cursor_x - 1)
                        .map(|(i, _)| i)
                        .unwrap_or(line.len());
                    let end = line
                        .char_indices()
                        .nth(self.cursor_x)
                        .map(|(i, _)| i)
                        .unwrap_or(line.len());
                    line.replace_range(byte_idx..end, "");
                    self.cursor_x -= 1;
                } else if self.cursor_y > 0 {
                    let line = self.buffer.remove(self.cursor_y);
                    self.cursor_y -= 1;
                    self.cursor_x = self.buffer[self.cursor_y].chars().count();
                    self.buffer[self.cursor_y].push_str(&line);
                }
                self.modified = true;
            }
        }
        pub fn newline(&mut self) {
            if self.cursor_y >= self.buffer.len() {
                self.buffer.push(String::new());
                self.cursor_y = self.buffer.len() - 1;
            }
            let line = self.buffer.remove(self.cursor_y);
            let byte_idx = line
                .char_indices()
                .nth(self.cursor_x)
                .map(|(i, _)| i)
                .unwrap_or(line.len());
            let tail = String::from(&line[byte_idx..]);
            let head = String::from(&line[..byte_idx]);
            self.buffer.insert(self.cursor_y, head);
            self.buffer.insert(self.cursor_y + 1, tail);
            self.cursor_y += 1;
            self.cursor_x = 0;
            self.modified = true;
        }
        pub fn move_up(&mut self) {
            if self.cursor_y > 0 {
                self.cursor_y -= 1;
                self.cursor_x = self
                    .cursor_x
                    .min(self.buffer[self.cursor_y].chars().count());
            }
        }
        pub fn move_down(&mut self) {
            if self.cursor_y + 1 < self.buffer.len() {
                self.cursor_y += 1;
                self.cursor_x = self
                    .cursor_x
                    .min(self.buffer[self.cursor_y].chars().count());
            }
        }
        pub fn move_left(&mut self) {
            if self.cursor_x > 0 {
                self.cursor_x -= 1;
            } else if self.cursor_y > 0 {
                self.cursor_y -= 1;
                self.cursor_x = self.buffer[self.cursor_y].chars().count();
            }
        }
        pub fn move_right(&mut self) {
            if self.cursor_y < self.buffer.len() {
                let len = self.buffer[self.cursor_y].chars().count();
                if self.cursor_x < len {
                    self.cursor_x += 1;
                } else if self.cursor_y + 1 < self.buffer.len() {
                    self.cursor_y += 1;
                    self.cursor_x = 0;
                }
            }
        }
        /// The line the cursor is on.
        pub fn current_line(&self) -> &str {
            self.buffer.get(self.cursor_y).map_or("", String::as_str)
        }
    }

    impl Default for Editor {
        fn default() -> Self {
            Self::new()
        }
    }

    #[cfg(feature = "qemu_raspi5b")]
    pub fn init() {
        crate::println!("[editor] Text editor initialized (qemu stub)");
    }

    /// The active buffer of the tabbed editor.
    #[cfg(feature = "qemu_raspi5b")]
    pub fn get_editor() -> &'static mut Editor {
        super::tabs::active_buffer()
    }

    #[cfg(all(test, feature = "std"))]
    mod tests {
        use super::*;

        const BINARY: &[u8] = &[0xff, 0xfe, 0x80];

        fn two_line_document() -> Editor {
            let mut doc = Editor::new();
            doc.new_file();
            doc.buffer = alloc::vec![String::from("first line"), String::from("second line")];
            doc.cursor_y = 1;
            doc
        }

        #[test]
        fn editor_copy_without_selection_copies_line() {
            let doc = two_line_document();
            let (copied, before, after) = crate::wm::clipboard::with_clipboard(|| {
                let before = crate::wm::clipboard::generation();
                doc.copy_current_line();
                let after = crate::wm::clipboard::generation();
                (crate::wm::clipboard::text(), before, after)
            });
            assert_eq!(copied.as_deref(), Some("second line"));
            assert_eq!(after, before + 1);
        }

        #[test]
        fn cut_puts_the_removed_line_on_the_clipboard() {
            let mut doc = two_line_document();
            let copied = crate::wm::clipboard::with_clipboard(|| {
                doc.cut_current_line();
                crate::wm::clipboard::text()
            });
            assert_eq!(copied.as_deref(), Some("second line"));
            assert_eq!(doc.buffer, ["first line"]);
        }

        #[test]
        fn editor_wheel_moves_top_line() {
            use crate::wm::controls::scroll::WHEEL_STEP_LINES;
            let mut doc = Editor::new();
            doc.view_rows = 4;
            doc.buffer = (0..20).map(|i| alloc::format!("line {i}")).collect();
            for _ in 0..3 {
                doc.scroll_lines(WHEEL_STEP_LINES);
            }
            assert_eq!(doc.top, 9);
            for _ in 0..4 {
                doc.scroll_lines(-WHEEL_STEP_LINES);
            }
            assert_eq!(doc.top, 0);
            doc.scroll_lines(1000);
            assert_eq!(doc.top, 16);
        }

        #[test]
        fn open_refuses_a_non_utf8_file_and_binds_nothing() {
            let _guard = crate::test_support::serial_guard();
            crate::fs::vfs::init();
            crate::fs::vfs::write_file("/tmp/bad.bin", BINARY).unwrap();
            let mut doc = Editor::new();
            assert_eq!(doc.open("/tmp/bad.bin"), Err(OpenError::NotText));
            assert_eq!(doc.filename, None);
            assert_eq!(doc.save(), Err("no filename"));
            assert_eq!(crate::fs::vfs::read_file("/tmp/bad.bin").unwrap(), BINARY);
        }

        #[test]
        fn open_reports_a_directory_as_unreadable() {
            let _guard = crate::test_support::serial_guard();
            crate::fs::vfs::init();
            let mut doc = Editor::new();
            assert_eq!(doc.open("/tmp"), Err(OpenError::Read(VfsError::NotAFile)));
            assert_eq!(doc.filename, None);
        }

        #[test]
        fn open_binds_an_empty_buffer_to_a_missing_path() {
            let _guard = crate::test_support::serial_guard();
            crate::fs::vfs::init();
            let mut doc = Editor::new();
            assert_eq!(doc.open("/tmp/new.txt"), Ok(()));
            assert_eq!(doc.filename.as_deref(), Some("/tmp/new.txt"));
            assert_eq!(doc.buffer, [String::new()]);
        }
    }
}

#[cfg(feature = "qemu_raspi5b")]
pub use editor_stub::*;

/// Multi-buffer tabbed editor (QEMU direct-FB path): up to MAX_BUFS buffers,
/// a tab strip, inline save-as / find prompt, and keyboard + click routing.
#[cfg(feature = "qemu_raspi5b")]
mod tabs {
    use super::editor_stub::{Editor, OpenError};
    use crate::wm::hit_region::{self, HitKind};
    use alloc::string::String;
    use alloc::vec::Vec;

    /// Maximum number of open buffers
    pub const MAX_BUFS: usize = 4;
    /// Height of the tab strip at the top of the client area
    const TAB_H: u32 = 22;
    const TAB_W: u32 = 128;
    const TAB_GAP: u32 = 2;
    const PLUS_W: u32 = 24;
    /// Height of the status bar and of the inline prompt row
    const ROW_H: u32 = 20;
    const CHAR_H: u32 = 16;
    const GUTTER: u32 = 40;
    const FRAME_BORDER: u32 = 2;
    const FRAME_TITLE: u32 = 24;
    pub const APP_NAME: &str = "Editor";
    const MAX_PROMPT: usize = 120;

    // Set-1 scancodes (same set as gui_shell / task_manager)
    const SC_ESC: u8 = 0x01;
    const SC_1: u8 = 0x02;
    const SC_4: u8 = 0x05;
    const SC_BACKSPACE: u8 = 0x0E;
    const SC_TAB: u8 = 0x0F;
    const SC_F: u8 = 0x21;
    const SC_S: u8 = 0x1F;
    const SC_A: u8 = 0x1E;
    const SC_N: u8 = 0x31;
    const SC_C: u8 = 0x2E;
    const SC_X: u8 = 0x2D;
    const SC_V: u8 = 0x2F;
    const SC_ENTER: u8 = 0x1C;
    const SC_F3: u8 = 0x3D;
    const SC_UP: u8 = 0x48;
    const SC_DOWN: u8 = 0x50;
    const SC_LEFT: u8 = 0x4B;
    const SC_RIGHT: u8 = 0x4D;

    #[derive(Clone, Copy, PartialEq)]
    enum PromptKind {
        SaveAs,
        Find,
    }

    struct Prompt {
        kind: PromptKind,
        text: String,
    }

    struct App {
        bufs: Vec<Editor>,
        active: usize,
        /// Some(..) = prompt mode: keys are redirected to the inline prompt
        prompt: Option<Prompt>,
        last_find: String,
        /// Highlighted find match in the active buffer: (line, char col, char len)
        hl: Option<(usize, usize, usize)>,
        /// One-shot status message (cleared on the next key)
        msg: Option<String>,
    }

    static mut APP: App = App {
        bufs: Vec::new(),
        active: 0,
        prompt: None,
        last_find: String::new(),
        hl: None,
        msg: None,
    };

    fn new_buffer() -> Editor {
        let mut e = Editor::new();
        e.new_file();
        e
    }

    fn app() -> &'static mut App {
        unsafe {
            let a = &mut *core::ptr::addr_of_mut!(APP);
            if a.bufs.is_empty() {
                a.bufs.push(new_buffer());
                a.active = 0;
            }
            a
        }
    }

    /// The active buffer (used by `Editor` consumers that want "the" editor).
    pub fn active_buffer() -> &'static mut Editor {
        let a = app();
        let i = a.active;
        &mut a.bufs[i]
    }

    fn base_name(e: &Editor) -> String {
        match &e.filename {
            Some(p) => String::from(p.rsplit('/').next().unwrap_or(p.as_str())),
            None => String::from("untitled"),
        }
    }

    /// x offset (from the client's left edge) of tab `i`; `i == len` is '+'.
    fn tab_offset(i: usize) -> u32 {
        4 + i as u32 * (TAB_W + TAB_GAP)
    }

    impl App {
        fn switch(&mut self, idx: usize) {
            if idx >= self.bufs.len() {
                return;
            }
            self.active = idx;
            self.prompt = None;
            self.hl = None;
            self.msg = None;
        }

        fn add(&mut self) -> bool {
            if self.bufs.len() >= MAX_BUFS {
                self.msg = Some(String::from("Maximum of 4 buffers open"));
                return false;
            }
            self.bufs.push(new_buffer());
            let idx = self.bufs.len() - 1;
            self.switch(idx);
            true
        }

        fn open_prompt(&mut self, kind: PromptKind) {
            let text = match kind {
                PromptKind::SaveAs => self.bufs[self.active].filename.clone().unwrap_or_default(),
                PromptKind::Find => self.last_find.clone(),
            };
            self.prompt = Some(Prompt { kind, text });
            self.msg = None;
        }

        fn save_active(&mut self, path: Option<&str>) {
            let e = &mut self.bufs[self.active];
            let r = match path {
                Some(p) => e.save_as(p),
                None => e.save(),
            };
            if let Err(err) = r {
                self.msg = Some(alloc::format!("Save failed: {}", err));
            }
        }

        /// Plain substring search from the cursor (wrapping). `skip_current`
        /// starts one char after the cursor (used when repeating).
        fn find(&mut self, query: &str, skip_current: bool) -> bool {
            if query.is_empty() {
                return false;
            }
            let e = &mut self.bufs[self.active];
            let n = e.buffer.len();
            if n == 0 {
                return false;
            }
            let qlen = query.chars().count();
            let mut hit: Option<(usize, usize)> = None;
            for step in 0..=n {
                let y = (e.cursor_y + step) % n;
                let line = &e.buffer[y];
                let start_col = if step == 0 {
                    e.cursor_x + skip_current as usize
                } else {
                    0
                };
                let Some((start_byte, _)) = line.char_indices().nth(start_col) else {
                    continue;
                };
                if let Some(rel) = line[start_byte..].find(query) {
                    hit = Some((y, line[..start_byte + rel].chars().count()));
                    break;
                }
            }
            match hit {
                Some((y, col)) => {
                    e.cursor_y = y;
                    e.cursor_x = col;
                    self.hl = Some((y, col, qlen));
                    self.msg = None;
                    true
                }
                None => {
                    self.hl = None;
                    self.msg = Some(alloc::format!("Not found: {}", query));
                    false
                }
            }
        }

        /// F3 / Enter-in-find: jump to the next match of the last query.
        fn find_next(&mut self) {
            if self.last_find.is_empty() {
                self.open_prompt(PromptKind::Find);
                return;
            }
            let q = self.last_find.clone();
            let repeat = self.hl.is_some();
            self.find(&q, repeat);
        }

        fn prompt_key(&mut self, scancode: u8, shift: bool) {
            match scancode {
                SC_ESC => self.prompt = None,
                SC_ENTER => {
                    let Some(p) = self.prompt.take() else { return };
                    match p.kind {
                        PromptKind::SaveAs => {
                            if !p.text.is_empty() {
                                self.save_active(Some(&p.text));
                            }
                        }
                        PromptKind::Find => {
                            if !p.text.is_empty() {
                                let repeat = self.hl.is_some() && p.text == self.last_find;
                                self.last_find = p.text.clone();
                                self.find(&p.text, repeat);
                            }
                            // Stay in find mode so Enter repeats the search
                            self.prompt = Some(p);
                        }
                    }
                }
                SC_BACKSPACE => {
                    if let Some(p) = self.prompt.as_mut() {
                        p.text.pop();
                    }
                }
                _ => {
                    if let Some(c) = crate::usb::hid::scancode_to_ascii(scancode, shift) {
                        if (' '..='~').contains(&c) {
                            if let Some(p) = self.prompt.as_mut() {
                                if p.text.len() < MAX_PROMPT {
                                    p.text.push(c);
                                }
                            }
                        }
                    }
                }
            }
        }

        fn edit_key(&mut self, scancode: u8, shift: bool) -> bool {
            let e = &mut self.bufs[self.active];
            match scancode {
                SC_ENTER => e.newline(),
                SC_BACKSPACE => e.backspace(),
                SC_TAB => {
                    for _ in 0..4 {
                        e.insert_char(' ');
                    }
                }
                SC_UP => e.move_up(),
                SC_DOWN => e.move_down(),
                SC_LEFT => e.move_left(),
                SC_RIGHT => e.move_right(),
                _ => match crate::usb::hid::scancode_to_ascii(scancode, shift) {
                    Some(c) if (' '..='~').contains(&c) => e.insert_char(c),
                    _ => return false,
                },
            }
            // Edits/cursor moves invalidate the find highlight
            self.hl = None;
            true
        }
    }

    impl App {
        /// Route one key press; false leaves it to the window manager.
        fn route_key(&mut self, scancode: u8) -> bool {
            use crate::usb::hid;
            let shift = hid::shift_held();
            if self.prompt.is_some() {
                // Prompt mode: every key goes to the inline prompt
                self.prompt_key(scancode, shift);
                true
            } else if scancode == SC_F3 {
                self.find_next();
                true
            } else if hid::alt_held() {
                self.alt_key(scancode)
            } else if hid::ctrl_held() {
                self.ctrl_key(scancode);
                true
            } else {
                self.edit_key(scancode, shift)
            }
        }

        /// Alt+1..4 picks a tab; Alt+Tab, Alt+F4 etc. stay with the WM.
        fn alt_key(&mut self, scancode: u8) -> bool {
            let is_tab_number = (SC_1..=SC_4).contains(&scancode);
            if is_tab_number {
                self.switch((scancode - SC_1) as usize);
            }
            is_tab_number
        }

        /// Editor shortcuts; every Ctrl chord is consumed.
        fn ctrl_key(&mut self, scancode: u8) {
            match scancode {
                SC_N => {
                    self.add();
                }
                SC_A => self.open_prompt(PromptKind::SaveAs),
                SC_F => self.open_prompt(PromptKind::Find),
                SC_S if self.bufs[self.active].filename.is_some() => self.save_active(None),
                SC_S => self.open_prompt(PromptKind::SaveAs),
                SC_C => self.bufs[self.active].copy_current_line(),
                SC_X => self.bufs[self.active].cut_current_line(),
                SC_V => self.bufs[self.active].paste_clipboard(),
                _ => {}
            }
        }
    }

    /// Keyboard routing for the focused Editor window. Returns true if consumed.
    pub fn handle_key(scancode: u8) -> bool {
        if crate::wm::window::get_title(crate::wm::window::focused_id()) != APP_NAME {
            return false;
        }
        let a = app();
        a.msg = None;
        let consumed = a.route_key(scancode);
        if consumed {
            crate::wm::dirty::mark();
        }
        consumed
    }

    /// Router entry point: the strip region already matched, so the app's own
    /// geometry in `handle_click` picks the tab.
    fn on_tab_strip_hit(hit: &hit_region::Hit) -> bool {
        handle_click(hit.screen_x, hit.screen_y)
    }

    /// Re-register the tab strip after `window_target` cleared the regions.
    fn register_tab_strip(win_id: u32, client_w: u32) {
        hit_region::set_handler(win_id, on_tab_strip_hit);
        hit_region::register(win_id, 0, 0, client_w, TAB_H, 0, HitKind::Tab);
    }

    /// Tab-strip click handling (screen coords). Returns true if consumed.
    pub fn handle_click(cx: u32, cy: u32) -> bool {
        use crate::wm::window;
        let Some(win_id) = window::find_by_title(APP_NAME) else {
            return false;
        };
        let Some((x, y, w, _h)) = window::get_info(win_id) else {
            return false;
        };
        let client_x = x + FRAME_BORDER;
        let client_y = y + FRAME_BORDER + FRAME_TITLE;
        let client_w = w.saturating_sub(2 * FRAME_BORDER);
        if cx < client_x || cx >= client_x + client_w || cy < client_y || cy >= client_y + TAB_H {
            return false;
        }
        let a = app();
        let rel_x = cx - client_x;
        let n = a.bufs.len();
        let slots = if n < MAX_BUFS { n + 1 } else { n };
        for i in 0..slots {
            let bx = tab_offset(i);
            let bw = if i < n { TAB_W } else { PLUS_W };
            if rel_x >= bx && rel_x < bx + bw && cy >= client_y + 2 && cy < client_y + TAB_H - 2 {
                window::focus(win_id);
                if i < n {
                    a.switch(i);
                } else {
                    a.add();
                }
                crate::wm::dirty::mark();
                return true;
            }
        }
        false
    }

    /// Feed a character into the active buffer (shell automation).
    pub fn feed_key(c: char) {
        let a = app();
        let e = &mut a.bufs[a.active];
        match c {
            '\n' => e.newline(),
            '\u{8}' => e.backspace(),
            _ => e.insert_char(c),
        }
        a.hl = None;
    }

    fn unsaved() -> Vec<String> {
        app()
            .bufs
            .iter()
            .filter(|b| b.modified)
            .map(base_name)
            .collect()
    }

    /// A path under Documents that no file has yet.
    fn new_path() -> String {
        let dir = alloc::format!("{}/Documents", crate::users::home_path());
        let _ = crate::fs::vfs::mkdir(&dir);
        let mut path = alloc::format!("{dir}/untitled.txt");
        let mut number = 1;
        while crate::fs::vfs::stat(&path).is_some() {
            number += 1;
            path = alloc::format!("{dir}/untitled-{number}.txt");
        }
        path
    }

    /// Write every changed buffer; one without a name goes into Documents,
    /// and the notification says where.
    fn save_all() -> Result<(), String> {
        for buf in app().bufs.iter_mut().filter(|b| b.modified) {
            let path = buf.filename.clone().unwrap_or_else(new_path);
            buf.save_as(&path)
                .map_err(|why| alloc::format!("{path}: {why}"))?;
        }
        Ok(())
    }

    /// Drop the changed buffers.
    fn discard() {
        let a = app();
        a.bufs.retain(|b| !b.modified);
        a.active = 0;
        a.prompt = None;
        a.hl = None;
    }

    pub const DOCUMENT: crate::wm::close_guard::Document = crate::wm::close_guard::Document {
        title: APP_NAME,
        unsaved,
        save: save_all,
        discard,
    };

    /// The tab already showing `path`.
    fn tab_for(path: &str) -> Option<usize> {
        app()
            .bufs
            .iter()
            .position(|b| b.filename.as_deref() == Some(path))
    }

    /// The tab a newly opened document goes into: the active one while it is
    /// untouched and untitled, else a new one.
    fn free_tab() -> Option<usize> {
        let a = app();
        let cur = &a.bufs[a.active];
        let pristine = cur.filename.is_none()
            && !cur.modified
            && cur.buffer.len() <= 1
            && cur.buffer.first().is_none_or(|l| l.is_empty());
        if pristine {
            Some(a.active)
        } else {
            (a.bufs.len() < MAX_BUFS).then_some(a.bufs.len())
        }
    }

    /// Focus the Editor window, creating it when there is none.
    fn editor_window() -> Result<u32, OpenError> {
        if let Some(id) = crate::wm::window::find_by_title(APP_NAME) {
            crate::wm::window::focus(id);
            return Ok(id);
        }
        crate::wm::window::create(300, 120, 640, 480, APP_NAME).ok_or(OpenError::NoWindow)
    }

    /// Put `path` into a tab. The file is read before any window or tab is
    /// made, so a failure leaves no trace.
    fn open_in_tab(path: &str) -> Result<u32, OpenError> {
        if let Some(i) = tab_for(path) {
            let win_id = editor_window()?;
            app().switch(i);
            return Ok(win_id);
        }
        let mut doc = new_buffer();
        doc.open(path)?;
        let idx = free_tab().ok_or(OpenError::NoFreeTab)?;
        let win_id = editor_window()?;
        let a = app();
        if idx == a.bufs.len() {
            a.bufs.push(doc);
        } else {
            a.bufs[idx] = doc;
        }
        a.switch(idx);
        Ok(win_id)
    }

    /// Open `path` in the Editor (reusing the tab already showing it) and
    /// return the window id.
    ///
    /// # Errors
    /// Why nothing was opened; the user has already been told.
    pub fn open_file(path: &str) -> Result<u32, OpenError> {
        let opened = open_in_tab(path);
        match &opened {
            Ok(_) => crate::println!("[editor] opened {}", path),
            Err(err) => {
                let message = alloc::format!("{path}: {err}");
                crate::println!("[editor] open failed: {}", message);
                crate::wm::notifications::error("Editor", &message);
            }
        }
        opened
    }

    /// Render the Editor window (QEMU direct-FB path).
    #[cfg(feature = "qemu_raspi5b")]
    pub fn render_to_windows(fb: &crate::display::fb::FramebufferInfo) {
        use crate::display::graphics as g;
        let Some(win_id) = crate::wm::window::find_by_title(APP_NAME) else {
            return;
        };
        let Some((x, y, w, h)) = crate::wm::window::get_info(win_id) else {
            return;
        };
        let focused = crate::wm::window::focused_id() == win_id;
        let a = app();

        let title = if a.bufs[a.active].modified {
            "Editor *"
        } else {
            APP_NAME
        };
        let fb = &crate::wm::scene::window_target(win_id, fb);
        let (cx, cy, cw, ch) =
            crate::wm::window_frame::draw_frame(fb, win_id, x, y, w, h, title, focused);
        if cw < GUTTER + 16 || ch < TAB_H + ROW_H + CHAR_H {
            return;
        }
        let theme = crate::wm::theme::current();
        register_tab_strip(win_id, cw);
        crate::wm::hit_region::set_wheel_handler(win_id, on_wheel);

        // Client background
        g::draw_rect(fb, cx, cy, cw, ch, theme.win_bg);

        // ── Tab strip: one tab per buffer (+ '+' while under MAX_BUFS) ──
        g::draw_rect(fb, cx, cy, cw, TAB_H, theme.title_bar_unfocused);
        let n = a.bufs.len();
        let slots = if n < MAX_BUFS { n + 1 } else { n };
        for i in 0..slots {
            let bx = cx + tab_offset(i);
            let by = cy + 2;
            let bw = if i < n { TAB_W } else { PLUS_W };
            if bx + bw > cx + cw {
                break;
            }
            let active = i == a.active && i < n;
            let bg = if active {
                theme.win_border
            } else {
                theme.btn_bg
            };
            let fg = if active {
                crate::wm::controls::on_color(theme.win_border)
            } else {
                theme.btn_text
            };
            g::draw_rect(fb, bx, by, bw, TAB_H - 4, bg);
            let label = if i < n {
                let e = &a.bufs[i];
                let l = alloc::format!(
                    "{} {}{}",
                    i + 1,
                    base_name(e),
                    if e.modified { "*" } else { "" }
                );
                let max = ((TAB_W - 8) / 8) as usize;
                let mut s: String = l.chars().take(max).collect();
                // keep the unsaved marker visible when the name is truncated
                if e.modified && l.chars().count() > max {
                    s.pop();
                    s.push('*');
                }
                s
            } else {
                String::from("+")
            };
            let tx = if i < n { bx + 4 } else { bx + (PLUS_W - 8) / 2 };
            g::draw_text(fb, tx, by + (TAB_H - 4 - CHAR_H) / 2, &label, fg, bg);
        }

        // ── Layout: text area / [prompt row] / status bar ──
        let prompt_h = if a.prompt.is_some() { ROW_H } else { 0 };
        let bottom_h = ROW_H + prompt_h;
        let text_y = cy + TAB_H;
        let text_h = ch.saturating_sub(TAB_H + bottom_h);
        let rows = ((text_h.saturating_sub(2)) / CHAR_H).max(1) as usize;
        let cols = ((cw - GUTTER - 4) / 8).max(1) as usize;

        let hl = a.hl;
        let prompt_open = a.prompt.is_some();
        let e = &mut a.bufs[a.active];
        e.view_rows = rows;

        // Keep the cursor visible
        if e.cursor_y < e.top {
            e.top = e.cursor_y;
        } else if e.cursor_y >= e.top + rows {
            e.top = e.cursor_y + 1 - rows;
        }
        let left = if e.cursor_x >= cols {
            e.cursor_x - cols / 2
        } else {
            0
        };

        for r in 0..rows {
            let i = e.top + r;
            let Some(line) = e.buffer.get(i) else { break };
            let ly = text_y + 2 + r as u32 * CHAR_H;
            let num = alloc::format!("{:>3}", i + 1);
            g::draw_text(fb, cx + 6, ly, &num, theme.label_text_dim, theme.win_bg);
            let text: String = line.chars().skip(left).take(cols).collect();
            g::draw_text(fb, cx + GUTTER, ly, &text, theme.label_text, theme.win_bg);

            // Find match: inverted colors
            if let Some((hy, hc, hlen)) = hl {
                if hy == i && hc + hlen > left {
                    let from = hc.saturating_sub(left);
                    let skip_in_match = left.saturating_sub(hc);
                    let take = (hlen - skip_in_match).min(cols.saturating_sub(from));
                    let m: String = line.chars().skip(hc + skip_in_match).take(take).collect();
                    g::draw_text(
                        fb,
                        cx + GUTTER + from as u32 * 8,
                        ly,
                        &m,
                        theme.win_bg,
                        theme.input_selection,
                    );
                }
            }
        }

        // Text cursor (hidden while the prompt owns the keyboard)
        if !prompt_open && e.cursor_y >= e.top && e.cursor_y < e.top + rows {
            let cur_y = text_y + 2 + (e.cursor_y - e.top) as u32 * CHAR_H;
            let cur_x = cx + GUTTER + (e.cursor_x - left) as u32 * 8;
            g::draw_rect(fb, cur_x, cur_y, 2, CHAR_H, theme.label_text);
        }

        // ── Inline prompt row ──
        let max_chars = (cw.saturating_sub(16) / 8) as usize;
        if let Some(p) = a.prompt.as_ref() {
            let py = cy + ch - bottom_h;
            g::draw_rect(fb, cx, py, cw, ROW_H, theme.title_bar_unfocused);
            g::draw_rect(fb, cx, py, cw, 1, theme.menu_border);
            let label = match p.kind {
                PromptKind::SaveAs => "save as: ",
                PromptKind::Find => "find: ",
            };
            let avail = max_chars.saturating_sub(label.len() + 1);
            let tlen = p.text.chars().count();
            let shown: String = p.text.chars().skip(tlen.saturating_sub(avail)).collect();
            let line = alloc::format!("{}{}_", label, shown);
            g::draw_text(
                fb,
                cx + 8,
                py + 2,
                &line,
                theme.label_text,
                theme.title_bar_unfocused,
            );
        }

        // ── Status bar ──
        let status_y = cy + ch - ROW_H;
        g::draw_rect(fb, cx, status_y, cw, ROW_H, theme.menu_bg);
        g::draw_rect(fb, cx, status_y, cw, 1, theme.menu_border);
        let name = e
            .filename
            .clone()
            .unwrap_or_else(|| String::from("untitled"));
        let dot = if e.modified { " *" } else { "" };
        let status = match a.msg.as_ref() {
            Some(m) => alloc::format!("{}{} | {}", name, dot, m),
            None => alloc::format!(
                "{}{} | line {} col {} | ^N new ^S save ^A save-as ^F find",
                name,
                dot,
                e.cursor_y + 1,
                e.cursor_x + 1
            ),
        };
        let status: String = status.chars().take(max_chars).collect();
        g::draw_text(
            fb,
            cx + 8,
            status_y + 4,
            &status,
            theme.label_text_dim,
            theme.menu_bg,
        );
    }

    /// Wheel: scroll the active buffer by `WHEEL_STEP_LINES` lines per
    /// notch. `dy > 0` (wheel up) moves `top` toward the start of the file.
    fn on_wheel(_dx: i16, dy: i16) -> bool {
        let a = app();
        let e = &mut a.bufs[a.active];
        e.scroll_lines(-(dy as i32) * crate::wm::controls::scroll::WHEEL_STEP_LINES);
        crate::wm::dirty::mark();
        true
    }
}

#[cfg(feature = "qemu_raspi5b")]
pub use tabs::{
    feed_key, handle_click, handle_key, open_file, render_to_windows, DOCUMENT, MAX_BUFS,
};

/// Non-QEMU builds have no tab strip; clicks are never consumed.
#[cfg(not(feature = "qemu_raspi5b"))]
pub fn handle_click(_cx: u32, _cy: u32) -> bool {
    false
}
