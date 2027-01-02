//! Reusable modal Open / Save file dialog model.
//!
//! Provides a pure, host-testable state machine for browsing directories,
//! selecting files, entering a filename (backed by the shared [`TextField`]
//! with stem pre-selection on Save), and confirming overwrite when saving over
//! an existing entry.

use crate::wm::controls::text_field::TextField;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Mode of the file dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogMode {
    /// Choose an existing file to open.
    Open,
    /// Choose a destination path to save to (with overwrite confirmation).
    Save,
}

/// One row displayed in the dialog's file list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogEntry {
    pub name: String,
    pub is_dir: bool,
    pub size_bytes: u64,
}

/// Outcome returned when the user interacts with the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogAction {
    /// Dialog remains open; no final decision yet.
    None,
    /// User cancelled the dialog.
    Cancel,
    /// User confirmed opening the given full path.
    OpenFile(String),
    /// User confirmed saving to the given full path.
    SaveFile(String),
    /// User asked to enter a new directory; caller should populate entries.
    NavigateDir(String),
}

/// State of an open/save file dialog.
pub struct FileDialog {
    pub mode: DialogMode,
    pub dir: String,
    pub entries: Vec<DialogEntry>,
    pub selected: Option<usize>,
    pub filename: TextField,
    pub confirm_overwrite: bool,
    pub visible: bool,
}

impl FileDialog {
    /// Create a new visible file dialog rooted at `dir`.
    #[must_use]
    pub fn new(mode: DialogMode, dir: &str, initial_name: &str) -> Self {
        let mut filename = TextField::new();
        filename.set(initial_name);
        if mode == DialogMode::Save && !initial_name.is_empty() {
            filename.select_stem();
        }
        Self {
            mode,
            dir: normalize_dir(dir),
            entries: Vec::new(),
            selected: None,
            filename,
            confirm_overwrite: false,
            visible: true,
        }
    }

    /// Replace the visible directory listing (directories first, then files).
    pub fn set_entries(&mut self, mut entries: Vec<DialogEntry>) {
        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
        self.entries = entries;
        self.selected = None;
        self.confirm_overwrite = false;
    }

    /// Return breadcrumb path segments for the current directory.
    #[must_use]
    pub fn breadcrumbs(&self) -> Vec<String> {
        let mut crumbs = Vec::new();
        crumbs.push(String::from("/"));
        for seg in self.dir.split('/') {
            if !seg.is_empty() {
                crumbs.push(String::from(seg));
            }
        }
        crumbs
    }

    /// Navigate to the parent directory if not already at `/`.
    pub fn go_up(&mut self) -> DialogAction {
        if self.dir == "/" {
            return DialogAction::None;
        }
        let parent = match self.dir.rsplit_once('/') {
            Some(("", _)) | None => "/",
            Some((p, _)) => p,
        };
        self.dir = normalize_dir(parent);
        self.confirm_overwrite = false;
        DialogAction::NavigateDir(self.dir.clone())
    }

    /// Select an entry by index; if it is a file, mirror its name into the field.
    pub fn select(&mut self, index: usize) {
        if let Some(entry) = self.entries.get(index) {
            self.selected = Some(index);
            self.confirm_overwrite = false;
            if !entry.is_dir {
                self.filename.set(&entry.name);
            }
        }
    }

    /// Activate (double-click / Enter) the currently selected entry.
    pub fn activate_selected(&mut self) -> DialogAction {
        let Some(idx) = self.selected else {
            return self.confirm();
        };
        let Some(entry) = self.entries.get(idx).cloned() else {
            return DialogAction::None;
        };
        if entry.is_dir {
            self.dir = join_path(&self.dir, &entry.name);
            self.confirm_overwrite = false;
            return DialogAction::NavigateDir(self.dir.clone());
        }
        self.filename.set(&entry.name);
        self.confirm()
    }

    /// Press the primary Open / Save button.
    pub fn confirm(&mut self) -> DialogAction {
        let name = self.filename.text().trim();
        if name.is_empty() {
            return DialogAction::None;
        }
        let full = join_path(&self.dir, name);
        match self.mode {
            DialogMode::Open => {
                self.visible = false;
                DialogAction::OpenFile(full)
            }
            DialogMode::Save => {
                let exists = self.entries.iter().any(|e| !e.is_dir && e.name == name);
                if exists && !self.confirm_overwrite {
                    self.confirm_overwrite = true;
                    return DialogAction::None;
                }
                self.visible = false;
                self.confirm_overwrite = false;
                DialogAction::SaveFile(full)
            }
        }
    }

    /// Cancel and close the dialog (or dismiss overwrite prompt first).
    pub fn cancel(&mut self) -> DialogAction {
        if self.confirm_overwrite {
            self.confirm_overwrite = false;
            return DialogAction::None;
        }
        self.visible = false;
        DialogAction::Cancel
    }
}

fn normalize_dir(dir: &str) -> String {
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        String::from("/")
    } else if trimmed.starts_with('/') {
        String::from(trimmed)
    } else {
        format!("/{trimmed}")
    }
}

fn join_path(dir: &str, name: &str) -> String {
    let clean = name.trim_start_matches('/');
    if dir == "/" {
        format!("/{clean}")
    } else {
        format!("{dir}/{clean}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entries() -> Vec<DialogEntry> {
        alloc::vec![
            DialogEntry {
                name: String::from("notes.txt"),
                is_dir: false,
                size_bytes: 120,
            },
            DialogEntry {
                name: String::from("docs"),
                is_dir: true,
                size_bytes: 0,
            },
        ]
    }

    #[test]
    fn save_dialog_preselects_stem_and_confirms_overwrite() {
        let mut dlg = FileDialog::new(DialogMode::Save, "/sd/home", "notes.txt");
        assert_eq!(dlg.filename.selected(), "notes");
        dlg.set_entries(sample_entries());
        assert_eq!(dlg.entries[0].name, "docs");

        // First confirm triggers overwrite prompt instead of closing.
        assert_eq!(dlg.confirm(), DialogAction::None);
        assert!(dlg.confirm_overwrite);
        assert!(dlg.visible);

        // Second confirm accepts the overwrite.
        assert_eq!(
            dlg.confirm(),
            DialogAction::SaveFile(String::from("/sd/home/notes.txt"))
        );
        assert!(!dlg.visible);
    }

    #[test]
    fn open_dialog_navigation_and_breadcrumbs() {
        let mut dlg = FileDialog::new(DialogMode::Open, "/sd/home/", "");
        assert_eq!(dlg.breadcrumbs(), alloc::vec!["/", "sd", "home"]);
        dlg.set_entries(sample_entries());
        dlg.select(0); // "docs" dir
        assert_eq!(
            dlg.activate_selected(),
            DialogAction::NavigateDir(String::from("/sd/home/docs"))
        );
        assert_eq!(
            dlg.go_up(),
            DialogAction::NavigateDir(String::from("/sd/home"))
        );
    }

    #[test]
    fn cancel_dismisses_overwrite_before_closing() {
        let mut dlg = FileDialog::new(DialogMode::Save, "/sd", "notes.txt");
        dlg.set_entries(sample_entries());
        let _ = dlg.confirm();
        assert!(dlg.confirm_overwrite);
        assert_eq!(dlg.cancel(), DialogAction::None);
        assert!(!dlg.confirm_overwrite);
        assert!(dlg.visible);
        assert_eq!(dlg.cancel(), DialogAction::Cancel);
        assert!(!dlg.visible);
    }
}
