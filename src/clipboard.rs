//! System-wide text clipboard shared by the Terminal, Editor, Notes and
//! every single-line text field (dialog prompts, browser address bar, App
//! Store search, start-menu search, file rename, settings fields).
//!
//! The clipboard holds UTF-8 text only and is capped at [`MAX_CLIPBOARD_BYTES`].
//! Longer text is truncated on a UTF-8 character boundary so the stored text
//! is always valid. Every [`set_text`] call bumps the [`generation`] counter.

use crate::sync::spinlock::Spinlock;

/// Largest clipboard payload, in bytes (64 KiB).
///
/// Text longer than this is truncated on a char boundary, never in the middle
/// of a multi-byte UTF-8 character.
pub const MAX_CLIPBOARD_BYTES: usize = 64 * 1024;

/// Set-1 scancodes used by [`edit_shortcut`].
const SC_C: u8 = 0x2E; // 'C' — copy
const SC_X: u8 = 0x2D; // 'X' — cut
const SC_V: u8 = 0x2F; // 'V' — paste
const SC_A: u8 = 0x1E; // 'A' — select all

/// The clipboard's contents plus a monotonic generation counter.
struct State {
    text: alloc::string::String,
    generation: u64,
}

static CLIPBOARD: Spinlock<State> = Spinlock::new(State {
    text: alloc::string::String::new(),
    generation: 0,
});

/// Set the clipboard contents from `text`.
///
/// Text longer than [`MAX_CLIPBOARD_BYTES`] is truncated on a char boundary.
/// Bumps [`generation`] on every call.
pub fn set_text(text: &str) {
    let mut guard = CLIPBOARD.lock();
    let bytes = text.as_bytes();
    let len = if bytes.len() <= MAX_CLIPBOARD_BYTES {
        bytes.len()
    } else {
        truncate_char_boundary(text, MAX_CLIPBOARD_BYTES)
    };
    guard.text.clear();
    guard.text.push_str(&text[..len]);
    guard.generation = guard.generation.wrapping_add(1);
}

/// Get the current clipboard contents, if any.
pub fn text() -> Option<alloc::string::String> {
    let guard = CLIPBOARD.lock();
    if guard.text.is_empty() {
        None
    } else {
        Some(guard.text.clone())
    }
}

/// True when the clipboard holds non-empty text.
pub fn has_text() -> bool {
    !CLIPBOARD.lock().text.is_empty()
}

/// Monotonic generation counter, bumped on every [`set_text`] call.
pub fn generation() -> u64 {
    CLIPBOARD.lock().generation
}

/// Cut `text` at the first char boundary that keeps it within `max_bytes`,
/// returning the byte length of the prefix to keep.
fn truncate_char_boundary(text: &str, max_bytes: usize) -> usize {
    let mut used = 0usize;
    for (i, ch) in text.char_indices() {
        let n = ch.len_utf8();
        if used + n > max_bytes {
            return i;
        }
        used += n;
    }
    text.len()
}

/// Action produced by a Ctrl key chord in a single-line text field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipAction {
    /// Copy the field's text to the clipboard.
    Copy,
    /// Copy the field's text to the clipboard, then clear the field.
    Cut,
    /// Insert the clipboard text at the cursor.
    Paste,
    /// Select the whole field (no-op for fields without a selection model).
    SelectAll,
}

/// Map a Ctrl+scancode chord to a clipboard action.
///
/// Returns `None` when Ctrl is not held or the scancode is not bound.
/// `shift` is accepted for symmetry with the keyboard state but is not used
/// to distinguish actions (Ctrl+C stays a copy, not a SIGINT, in fields).
pub fn edit_shortcut(scancode: u8, ctrl: bool, _shift: bool) -> Option<ClipAction> {
    if !ctrl {
        return None;
    }
    match scancode {
        SC_C => Some(ClipAction::Copy),
        SC_X => Some(ClipAction::Cut),
        SC_V => Some(ClipAction::Paste),
        SC_A => Some(ClipAction::SelectAll),
        _ => None,
    }
}

/// Apply a clipboard action to a single-line text field.
///
/// `cursor` is the byte offset of the caret within `field` and is updated by
/// [`ClipAction::Cut`] and [`ClipAction::Paste`]. Newlines are stripped from
/// pasted text, so multi-line clipboard contents stay on one line.
///
/// The action is pure with respect to `field`/`cursor` except for the
/// clipboard itself: [`ClipAction::Copy`] and [`ClipAction::Cut`] write the
/// field's text to the system clipboard.
pub fn apply(field: &mut alloc::string::String, cursor: &mut usize, action: ClipAction) {
    match action {
        ClipAction::Copy => set_text(field),
        ClipAction::Cut => {
            set_text(field);
            field.clear();
            *cursor = 0;
        }
        ClipAction::Paste => {
            let Some(clip) = text() else { return };
            let filtered: alloc::string::String =
                clip.chars().filter(|c| *c != '\n' && *c != '\r').collect();
            field.insert_str(*cursor, &filtered);
            *cursor += filtered.len();
        }
        ClipAction::SelectAll => {
            // Fields without an explicit selection model treat the whole
            // field as the selection, so Copy/Cut already cover this.
        }
    }
}

/// Serializes clipboard access in tests: the clipboard is a global, so host
/// tests running in parallel must not interleave `set_text`/`text` calls.
#[cfg(test)]
static CLIPBOARD_TEST_LOCK: Spinlock<()> = Spinlock::new(());

/// Run `f` with exclusive access to the clipboard (tests only).
#[cfg(test)]
pub(crate) fn with_clipboard<R>(f: impl FnOnce() -> R) -> R {
    let _guard = CLIPBOARD_TEST_LOCK.lock();
    f()
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn clipboard_set_get_roundtrip_and_generation() {
        let gen_before = generation();
        let (has, got, gen_after) = with_clipboard(|| {
            set_text("clipboard-rt-hello");
            (has_text(), text(), generation())
        });
        assert!(has);
        assert_eq!(got.as_deref(), Some("clipboard-rt-hello"));
        assert!(gen_after > gen_before);
        assert!(generation() > gen_before);
    }

    #[test]
    fn clipboard_truncates_on_char_boundary() {
        with_clipboard(|| {
            // Exactly MAX_CLIPBOARD_BYTES is kept in full.
            let mut exact = alloc::string::String::new();
            for _ in 0..MAX_CLIPBOARD_BYTES {
                exact.push('a');
            }
            set_text(&exact);
            assert_eq!(text().as_deref(), Some(exact.as_str()));

            // One 4-byte emoji past the cap: the emoji is dropped on the char
            // boundary, all 'a's are kept.
            let mut long = alloc::string::String::new();
            for _ in 0..MAX_CLIPBOARD_BYTES {
                long.push('a');
            }
            long.push('🦞');
            set_text(&long);
            let got = text().unwrap();
            assert_eq!(got.len(), MAX_CLIPBOARD_BYTES);
            assert!(!got.contains('🦞'));
            assert!(got.chars().all(|c| c == 'a'));
        });
    }

    #[test]
    fn field_paste_inserts_at_cursor_and_strips_newlines() {
        let (field, cursor) = with_clipboard(|| {
            set_text("xy\nz\rw");
            let mut field = alloc::string::String::from("ab");
            let mut cursor = 1;
            apply(&mut field, &mut cursor, ClipAction::Paste);
            (field, cursor)
        });
        assert_eq!(field, "axyzwb");
        assert_eq!(cursor, 5);
    }

    #[test]
    fn field_cut_copies_and_clears() {
        let (field, cursor, copied) = with_clipboard(|| {
            set_text("old");
            let mut field = alloc::string::String::from("abc");
            let mut cursor = 3;
            apply(&mut field, &mut cursor, ClipAction::Copy);
            apply(&mut field, &mut cursor, ClipAction::Cut);
            (field, cursor, text())
        });
        assert_eq!(field, "");
        assert_eq!(cursor, 0);
        assert_eq!(copied.as_deref(), Some("abc"));
    }
}
