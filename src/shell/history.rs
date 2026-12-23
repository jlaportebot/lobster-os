//! Command history, shared by the serial console and the Terminal window and
//! kept in [`PATH`] so that it survives a reboot.

use crate::fs::vfs::{self, VfsError};
use crate::sync::spinlock::Spinlock;
use alloc::collections::VecDeque;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Where the history is kept.
pub const PATH: &str = "/home/user/.lobster_history";
/// Most commands kept.
pub const MAX_ENTRIES: usize = 100;
/// Largest history file; the oldest commands go first.
pub const MAX_FILE_BYTES: usize = 8 * 1024;

/// The remembered commands, oldest first.
#[derive(Default)]
pub struct History {
    entries: VecDeque<String>,
    /// Size of [`History::to_text`].
    bytes: usize,
}

impl History {
    /// Remember `line` unless it is empty or repeats the one before.
    /// Returns whether the history changed.
    pub fn push(&mut self, line: &str) -> bool {
        let line = line.trim();
        if line.is_empty() || self.entries.back().is_some_and(|last| last == line) {
            return false;
        }
        self.bytes += line.len() + 1;
        self.entries.push_back(line.to_string());
        while self.entries.len() > MAX_ENTRIES || self.bytes > MAX_FILE_BYTES {
            match self.entries.pop_front() {
                Some(oldest) => self.bytes -= oldest.len() + 1,
                None => break,
            }
        }
        true
    }

    /// The history a file holds.
    pub fn from_text(text: &str) -> Self {
        let mut history = Self::default();
        for line in text.lines() {
            history.push(line);
        }
        history
    }

    /// One command per line.
    pub fn to_text(&self) -> String {
        let mut text = String::with_capacity(self.bytes);
        for entry in &self.entries {
            text.push_str(entry);
            text.push('\n');
        }
        text
    }

    /// The command `back` steps before the prompt; 1 is the newest.
    fn back(&self, back: usize) -> Option<&str> {
        let index = self.entries.len().checked_sub(back)?;
        self.entries.get(index).map(String::as_str)
    }
}

/// Where one keyboard is while it walks the history with Up and Down.
pub struct Recall {
    /// Steps back from the prompt; 0 is the line being typed.
    back: usize,
    /// What was typed before the first Up.
    draft: String,
}

impl Recall {
    /// A keyboard that is not recalling anything.
    pub const fn new() -> Self {
        Self {
            back: 0,
            draft: String::new(),
        }
    }

    /// The line to show after Up, when `typed` is on screen now.
    pub fn older(&mut self, history: &History, typed: &str) -> Option<String> {
        let entry = history.back(self.back + 1)?;
        if self.back == 0 {
            self.draft = typed.to_string();
        }
        self.back += 1;
        Some(entry.to_string())
    }

    /// The line to show after Down.
    pub fn newer(&mut self, history: &History) -> Option<String> {
        self.back = self.back.checked_sub(1)?;
        if self.back == 0 {
            return Some(core::mem::take(&mut self.draft));
        }
        history.back(self.back).map(ToString::to_string)
    }

    /// The line was entered or cancelled.
    pub fn reset(&mut self) {
        self.back = 0;
        self.draft.clear();
    }
}

impl Default for Recall {
    fn default() -> Self {
        Self::new()
    }
}

/// `None` until the file has been read.
static HISTORY: Spinlock<Option<History>> = Spinlock::new(None);

/// Run `use_it` on the history, reading the file the first time. A file that
/// exists but cannot be read is left alone and tried again later.
fn with<R>(use_it: impl FnOnce(&mut History) -> R) -> Option<R> {
    let mut slot = HISTORY.lock();
    if slot.is_none() {
        *slot = match vfs::read_file(PATH) {
            Ok(data) => Some(History::from_text(&String::from_utf8_lossy(&data))),
            Err(VfsError::NotFound) => Some(History::default()),
            Err(err) => {
                crate::println!("history: cannot read {}: {:?}", PATH, err);
                None
            }
        };
    }
    slot.as_mut().map(use_it)
}

/// Remember a command that is about to run and save the history.
pub fn record(line: &str) {
    let changed = with(|history| history.push(line).then(|| history.to_text()));
    let Some(Some(text)) = changed else {
        return;
    };
    if let Err(err) = vfs::write_file(PATH, text.as_bytes()) {
        crate::println!("history: cannot save {}: {:?}", PATH, err);
    }
}

/// Every remembered command, oldest first.
pub fn entries() -> Vec<String> {
    with(|history| history.entries.iter().cloned().collect()).unwrap_or_default()
}

/// Step `recall` one command back (`is_older`) or forward.
pub fn step(recall: &mut Recall, is_older: bool, typed: &str) -> Option<String> {
    with(|history| {
        if is_older {
            recall.older(history, typed)
        } else {
            recall.newer(history)
        }
    })
    .flatten()
}

/// Start a test from an empty history.
#[cfg(all(test, feature = "std"))]
pub(crate) fn clear_for_test() {
    *HISTORY.lock() = Some(History::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_repeated_lines_are_not_kept() {
        let mut history = History::default();
        assert!(history.push("ls"));
        assert!(!history.push("  ls "));
        assert!(!history.push("   "));
        assert!(history.push("free"));
        assert!(history.push("ls"));
        assert_eq!(history.to_text(), "ls\nfree\nls\n");
    }

    #[test]
    fn the_oldest_commands_go_at_either_limit() {
        let mut history = History::default();
        for n in 0..MAX_ENTRIES + 1 {
            history.push(&alloc::format!("echo {n}"));
        }
        assert_eq!(history.entries.len(), MAX_ENTRIES);
        assert_eq!(history.entries[0], "echo 1");
        let long = "x".repeat(MAX_FILE_BYTES / 4);
        for n in 0..5 {
            history.push(&alloc::format!("{n}{long}"));
        }
        assert!(history.to_text().len() <= MAX_FILE_BYTES);
    }

    #[test]
    fn a_saved_history_reads_back() {
        let history = History::from_text("ls\nfree\n");
        assert_eq!(history.to_text(), "ls\nfree\n");
    }

    #[test]
    fn up_and_down_walk_the_history_and_give_back_the_draft() {
        let history = History::from_text("one\ntwo\n");
        let mut recall = Recall::new();
        assert_eq!(recall.older(&history, "dr").as_deref(), Some("two"));
        assert_eq!(recall.older(&history, "two").as_deref(), Some("one"));
        assert_eq!(recall.older(&history, "one"), None);
        assert_eq!(recall.newer(&history).as_deref(), Some("two"));
        assert_eq!(recall.newer(&history).as_deref(), Some("dr"));
        assert_eq!(recall.newer(&history), None);
    }
}
