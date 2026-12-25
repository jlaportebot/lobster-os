//! The one text field of the system: text, caret, selection, clipboard and
//! undo. It is a pure model; [`super::text_field_draw`] draws it.
//!
//! Positions are byte offsets that always fall between characters.

use alloc::string::String;
use alloc::vec::Vec;

mod keys;

/// Undo steps kept.
const MAX_UNDO: usize = 100;

/// Where a caret movement goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    Up,
    Down,
    Start,
    End,
}

/// What the last change was, so that a typed word undoes in one step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Run {
    #[default]
    None,
    Typing,
}

#[derive(Debug, Clone)]
struct Snapshot {
    text: String,
    caret: usize,
    anchor: usize,
}

/// A line or, with [`TextField::multiline`], a page of editable text.
#[derive(Debug, Clone, Default)]
pub struct TextField {
    text: String,
    caret: usize,
    anchor: usize,
    is_multiline: bool,
    /// Most bytes the text may hold; 0 for no limit.
    limit: usize,
    /// The column Up and Down try to keep.
    goal: Option<usize>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    run: Run,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl TextField {
    /// An empty single line.
    pub const fn new() -> Self {
        Self {
            text: String::new(),
            caret: 0,
            anchor: 0,
            is_multiline: false,
            limit: 0,
            goal: None,
            undo: Vec::new(),
            redo: Vec::new(),
            run: Run::None,
        }
    }

    /// An empty field of several lines.
    pub const fn multiline() -> Self {
        let mut field = Self::new();
        field.is_multiline = true;
        field
    }

    /// Hold at most `bytes` bytes.
    pub const fn with_limit(mut self, bytes: usize) -> Self {
        self.limit = bytes;
        self
    }

    /// Replace everything, caret at the end, with no history.
    pub fn set(&mut self, text: &str) {
        self.text = self.allowed(text);
        self.caret = if self.is_multiline {
            0
        } else {
            self.text.len()
        };
        self.anchor = self.caret;
        self.undo.clear();
        self.redo.clear();
        self.run = Run::None;
        self.goal = None;
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    /// The selected bytes, if any are.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let range = (self.caret.min(self.anchor), self.caret.max(self.anchor));
        (range.0 != range.1).then_some(range)
    }

    /// The selected text; empty without a selection.
    pub fn selected(&self) -> &str {
        self.selection().map_or("", |(a, b)| &self.text[a..b])
    }

    /// Select from `anchor` to `caret`, each moved back onto a character.
    pub fn select(&mut self, anchor: usize, caret: usize) {
        self.anchor = self.boundary(anchor);
        self.caret = self.boundary(caret);
        self.run = Run::None;
        self.goal = None;
    }

    pub fn select_all(&mut self) {
        self.select(0, self.text.len());
    }

    /// Select a file name without its extension, as a rename does.
    pub fn select_stem(&mut self) {
        let end = match self.text.rfind('.') {
            Some(0) | None => self.text.len(),
            Some(dot) => dot,
        };
        self.select(0, end);
    }

    /// A click at `at`; `extend` keeps the selection's other end (Shift, drag).
    pub fn place(&mut self, at: usize, extend: bool) {
        let anchor = if extend { self.anchor } else { at };
        self.select(anchor, at);
    }

    /// A double click: the run of like characters around `at`.
    pub fn select_word(&mut self, at: usize) {
        let at = self.boundary(at);
        let here = self.text[at..]
            .chars()
            .next()
            .or_else(|| self.text[..at].chars().next_back());
        let Some(here) = here else {
            return;
        };
        let same = |c: char| c != '\n' && is_word(c) == is_word(here);
        let start = self.text[..at].trim_end_matches(same).len();
        let end = self.text.len() - self.text[at..].trim_start_matches(same).len();
        self.select(start, end);
    }

    /// Insert text in place of the selection (typing and paste).
    pub fn insert(&mut self, text: &str) {
        let added = self.allowed(text);
        if added.is_empty() && !text.is_empty() {
            return;
        }
        let is_key = added.chars().count() == 1 && !added.starts_with(char::is_whitespace);
        let joins = is_key && self.run == Run::Typing && self.selection().is_none();
        self.replace(&added, joins);
        self.run = if is_key { Run::Typing } else { Run::None };
    }

    /// Backspace; with `word`, the whole word before the caret.
    pub fn backspace(&mut self, word: bool) {
        let to = if word { Move::WordLeft } else { Move::Left };
        self.erase(to);
    }

    /// Delete; with `word`, the whole word after the caret.
    pub fn delete(&mut self, word: bool) {
        let to = if word { Move::WordRight } else { Move::Right };
        self.erase(to);
    }

    /// Move the caret; `extend` (Shift) grows the selection instead.
    pub fn travel(&mut self, to: Move, extend: bool) {
        let collapsed = match (self.selection(), extend, to) {
            (Some((start, _)), false, Move::Left) => Some(start),
            (Some((_, end)), false, Move::Right) => Some(end),
            _ => None,
        };
        let goal =
            matches!(to, Move::Up | Move::Down).then(|| self.goal.unwrap_or_else(|| self.column()));
        let caret = collapsed.unwrap_or_else(|| self.target(to, goal.unwrap_or(0)));
        self.caret = caret;
        if !extend {
            self.anchor = caret;
        }
        self.goal = goal;
        self.run = Run::None;
    }

    pub fn undo(&mut self) -> bool {
        let Some(back) = self.undo.pop() else {
            return false;
        };
        let now = self.snapshot();
        self.redo.push(now);
        self.restore(back);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(forward) = self.redo.pop() else {
            return false;
        };
        let now = self.snapshot();
        self.undo.push(now);
        self.restore(forward);
        true
    }

    /// The part of `text` this field can take.
    fn allowed(&self, text: &str) -> String {
        let keeps = |c: &char| !c.is_control() || (self.is_multiline && matches!(c, '\n' | '\t'));
        let mut kept = String::new();
        let selected = self.selection().map_or(0, |(a, b)| b - a);
        let room = match self.limit {
            0 => usize::MAX,
            limit => limit.saturating_sub(self.text.len() - selected),
        };
        for c in text.chars().filter(keeps) {
            if kept.len() + c.len_utf8() > room {
                break;
            }
            kept.push(c);
        }
        kept
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            caret: self.caret,
            anchor: self.anchor,
        }
    }

    fn restore(&mut self, state: Snapshot) {
        self.text = state.text;
        self.caret = state.caret;
        self.anchor = state.anchor;
        self.run = Run::None;
        self.goal = None;
    }

    /// Put `added` where the selection is, remembering the state before
    /// unless it `joins` the step already remembered.
    fn replace(&mut self, added: &str, joins: bool) {
        if !joins {
            if self.undo.len() == MAX_UNDO {
                self.undo.remove(0);
            }
            let now = self.snapshot();
            self.undo.push(now);
        }
        self.redo.clear();
        let (start, end) = self.selection().unwrap_or((self.caret, self.caret));
        self.text.replace_range(start..end, added);
        self.caret = start + added.len();
        self.anchor = self.caret;
        self.goal = None;
    }

    fn erase(&mut self, to: Move) {
        if self.selection().is_none() {
            let other = self.target(to, 0);
            if other == self.caret {
                return;
            }
            self.anchor = other;
        }
        self.replace("", false);
        self.run = Run::None;
    }

    fn boundary(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    fn line_start(&self, at: usize) -> usize {
        self.text[..at].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self, at: usize) -> usize {
        self.text[at..]
            .find('\n')
            .map_or(self.text.len(), |i| at + i)
    }

    /// Characters between the start of the caret's line and the caret.
    fn column(&self) -> usize {
        self.text[self.line_start(self.caret)..self.caret]
            .chars()
            .count()
    }

    /// The offset `column` characters into the line starting at `start`.
    fn at_column(&self, start: usize, column: usize) -> usize {
        let line = &self.text[start..self.line_end(start)];
        start
            + line
                .char_indices()
                .nth(column)
                .map_or(line.len(), |(i, _)| i)
    }

    fn target(&self, to: Move, column: usize) -> usize {
        let at = self.caret;
        let before = &self.text[..at];
        let after = &self.text[at..];
        match to {
            Move::Left => before.char_indices().next_back().map_or(0, |(i, _)| i),
            Move::Right => at + after.chars().next().map_or(0, char::len_utf8),
            Move::WordLeft => before
                .trim_end_matches(|c| !is_word(c))
                .trim_end_matches(is_word)
                .len(),
            Move::WordRight => {
                let rest = after.trim_start_matches(|c| !is_word(c));
                self.text.len() - rest.trim_start_matches(is_word).len()
            }
            Move::LineStart => self.line_start(at),
            Move::LineEnd => self.line_end(at),
            Move::Up => match self.line_start(at) {
                0 => 0,
                start => self.at_column(self.line_start(start - 1), column),
            },
            Move::Down => match self.line_end(at) {
                end if end == self.text.len() => end,
                end => self.at_column(end + 1, column),
            },
            Move::Start => 0,
            Move::End => self.text.len(),
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests;
