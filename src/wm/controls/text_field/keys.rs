//! Keys to edits, the same everywhere.

use super::{Move, TextField};

const BACKSPACE: u8 = 0x0E;
const ENTER: u8 = 0x1C;
const A: u8 = 0x1E;
const Y: u8 = 0x15;
const Z: u8 = 0x2C;
const X: u8 = 0x2D;
const C: u8 = 0x2E;
const V: u8 = 0x2F;
const HOME: u8 = 0x47;
const UP: u8 = 0x48;
const LEFT: u8 = 0x4B;
const RIGHT: u8 = 0x4D;
const END: u8 = 0x4F;
const DOWN: u8 = 0x50;
const DELETE: u8 = 0x53;

/// The movement a key asks for.
fn movement(scancode: u8, ctrl: bool) -> Option<Move> {
    Some(match (scancode, ctrl) {
        (LEFT, false) => Move::Left,
        (LEFT, true) => Move::WordLeft,
        (RIGHT, false) => Move::Right,
        (RIGHT, true) => Move::WordRight,
        (UP, _) => Move::Up,
        (DOWN, _) => Move::Down,
        (HOME, false) => Move::LineStart,
        (HOME, true) => Move::Start,
        (END, false) => Move::LineEnd,
        (END, true) => Move::End,
        _ => return None,
    })
}

impl TextField {
    /// Apply a key press; `ch` is the character it types, if any. False when
    /// the field has no use for the key (Escape, Tab, Enter in one line).
    pub fn key(&mut self, scancode: u8, ch: Option<char>, shift: bool, ctrl: bool) -> bool {
        if let Some(to) = movement(scancode, ctrl) {
            if !self.is_multiline && matches!(to, Move::Up | Move::Down) {
                return false;
            }
            self.travel(to, shift);
            return true;
        }
        match scancode {
            BACKSPACE => self.backspace(ctrl),
            DELETE => self.delete(ctrl),
            ENTER if self.is_multiline => self.insert("\n"),
            _ if ctrl => return self.shortcut(scancode, shift),
            _ => match ch.filter(|c| !c.is_control()) {
                Some(c) => self.insert(c.encode_utf8(&mut [0; 4])),
                None => return false,
            },
        }
        true
    }

    /// Ctrl+A/C/X/V/Z/Y; Ctrl+Shift+Z is redo too.
    fn shortcut(&mut self, scancode: u8, shift: bool) -> bool {
        match scancode {
            A => self.select_all(),
            C => self.copy(),
            X => {
                self.copy();
                if self.selection().is_some() {
                    self.backspace(false);
                }
            }
            V => {
                if let Some(text) = crate::clipboard::text() {
                    self.insert(&text);
                }
            }
            Z if !shift => {
                self.undo();
            }
            Y | Z => {
                self.redo();
            }
            _ => return false,
        }
        true
    }

    /// Copy the selection; without one the clipboard stays as it is.
    fn copy(&self) {
        if self.selection().is_some() {
            crate::clipboard::set_text(self.selected());
        }
    }
}
