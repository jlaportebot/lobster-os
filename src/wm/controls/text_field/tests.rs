//! The editing every field shares.

use super::*;

const LEFT: u8 = 0x4B;
const RIGHT: u8 = 0x4D;
const HOME: u8 = 0x47;
const END: u8 = 0x4F;
const DOWN: u8 = 0x50;
const A: u8 = 0x1E;
const C: u8 = 0x2E;
const V: u8 = 0x2F;
const Z: u8 = 0x2C;
const Y: u8 = 0x15;

fn field(text: &str) -> TextField {
    let mut field = TextField::new();
    field.set(text);
    field
}

fn typed(field: &mut TextField, text: &str) {
    for c in text.chars() {
        field.key(0, Some(c), false, false);
    }
}

#[test]
fn typing_replaces_a_preselected_name_but_keeps_its_extension() {
    let mut name = field("notes.txt");
    name.select_stem();
    typed(&mut name, "renamed");
    assert_eq!(name.text(), "renamed.txt");
    let mut folder = field("New Folder");
    folder.select_stem();
    typed(&mut folder, "proj");
    assert_eq!(folder.text(), "proj");
}

#[test]
fn shift_and_ctrl_arrows_select() {
    let mut f = field("one two");
    f.key(LEFT, None, true, false);
    assert_eq!(f.selected(), "o");
    f.key(LEFT, None, true, true);
    assert_eq!(f.selected(), "two");
    f.key(HOME, None, true, false);
    assert_eq!(f.selected(), "one two");
    f.key(LEFT, None, false, false);
    assert_eq!((f.caret(), f.selection()), (0, None));
    f.key(RIGHT, None, false, true);
    f.key(END, None, true, false);
    assert_eq!(f.selected(), " two");
}

#[test]
fn copy_paste_undo_and_redo() {
    let _guard = crate::test_support::serial_guard();
    let mut f = field("ab");
    f.key(A, None, false, true);
    f.key(C, None, false, true);
    f.key(END, None, false, false);
    f.key(V, None, false, true);
    assert_eq!(f.text(), "abab");
    f.key(Z, None, false, true);
    assert_eq!(f.text(), "ab");
    f.key(Y, None, false, true);
    assert_eq!(f.text(), "abab");
}

#[test]
fn a_typed_word_undoes_in_one_step() {
    let mut f = field("");
    typed(&mut f, "one two");
    assert!(f.undo());
    assert_eq!(f.text(), "one ");
    assert!(f.undo() && f.undo());
    assert_eq!(f.text(), "");
    assert!(!f.undo());
}

#[test]
fn double_click_selects_a_word_and_drag_extends() {
    let mut f = field("héllo wörld");
    f.select_word(8);
    assert_eq!(f.selected(), "wörld");
    f.place(0, false);
    f.place(3, true);
    assert_eq!(f.selected(), "hé");
}

#[test]
fn several_lines_keep_the_column_going_down() {
    let mut f = TextField::multiline();
    f.set("abcd\nx\nefgh");
    f.travel(Move::LineEnd, false);
    f.key(DOWN, None, false, false);
    assert_eq!(f.caret(), 6);
    f.key(DOWN, None, false, false);
    assert_eq!(f.caret(), 11);
}

#[test]
fn a_single_line_takes_no_newline_and_keeps_its_limit() {
    let mut f = TextField::new().with_limit(4);
    f.insert("a\nbcdef");
    assert_eq!(f.text(), "abcd");
}
