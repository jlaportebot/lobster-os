//! Closing never discards.

use super::*;
use core::sync::atomic::{AtomicBool, Ordering};

static IS_DIRTY: AtomicBool = AtomicBool::new(false);
static WAS_SAVED: AtomicBool = AtomicBool::new(false);

const FAKE: Document = Document {
    title: "Editor",
    unsaved: || match IS_DIRTY.load(Ordering::Relaxed) {
        true => alloc::vec![String::from("hello.txt")],
        false => Vec::new(),
    },
    save: || {
        WAS_SAVED.store(true, Ordering::Relaxed);
        IS_DIRTY.store(false, Ordering::Relaxed);
        Ok(())
    },
    discard: || IS_DIRTY.store(false, Ordering::Relaxed),
};

pub(super) fn documents() -> &'static [Document] {
    &[FAKE]
}

fn dirty_editor() -> u32 {
    crate::wm::window::init();
    IS_DIRTY.store(true, Ordering::Relaxed);
    WAS_SAVED.store(false, Ordering::Relaxed);
    *PENDING.lock() = None;
    crate::wm::window::create(10, 10, 300, 200, "Editor").unwrap()
}

#[test]
fn closing_an_unsaved_window_asks_and_cancel_keeps_everything() {
    let _guard = crate::test_support::serial_guard();
    let id = dirty_editor();
    crate::wm::window::request_close(id);
    assert!(crate::wm::window::exists(id));
    assert!(crate::wm::dialog::is_open());
    answer(Choice::Cancel);
    assert!(crate::wm::window::exists(id));
    assert!(IS_DIRTY.load(Ordering::Relaxed));
    crate::wm::window::destroy(id);
    crate::wm::dialog::init();
}

#[test]
fn save_writes_and_discard_forgets_before_the_window_goes() {
    let _guard = crate::test_support::serial_guard();
    for (choice, is_saved) in [(Choice::Save, true), (Choice::Discard, false)] {
        let id = dirty_editor();
        request(Ending::Window(id));
        answer(choice);
        assert!(!crate::wm::window::exists(id), "{choice:?}");
        assert_eq!(WAS_SAVED.load(Ordering::Relaxed), is_saved);
        assert!(!IS_DIRTY.load(Ordering::Relaxed));
        crate::wm::dialog::init();
    }
}

#[test]
fn a_saved_window_closes_at_once() {
    let _guard = crate::test_support::serial_guard();
    let id = dirty_editor();
    IS_DIRTY.store(false, Ordering::Relaxed);
    request(Ending::Window(id));
    assert!(!crate::wm::window::exists(id));
}
