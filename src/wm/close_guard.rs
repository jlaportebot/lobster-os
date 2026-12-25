//! The one way to end something that may hold unsaved work: closing a window,
//! logging out, restarting and shutting down all ask Save / Discard / Cancel
//! here first. Task Manager's "End" is the deliberate way around it.

use crate::sync::spinlock::Spinlock;
use alloc::string::String;
use alloc::vec::Vec;

/// What the user asked to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// One window.
    Window(u32),
    /// The session.
    LogOut,
    /// The machine, to start again.
    Restart,
    /// The machine.
    ShutDown,
}

/// The answer to the question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Write the work, then end.
    Save,
    /// End and lose the work.
    Discard,
    /// Keep everything as it is.
    Cancel,
}

/// An app that can hold work which is not on disk.
pub struct Document {
    /// The title of its window.
    pub title: &'static str,
    /// The names of what is unsaved; empty when nothing is.
    pub unsaved: fn() -> Vec<String>,
    /// Write all of it, or say why not.
    pub save: fn() -> Result<(), String>,
    /// Forget all of it.
    pub discard: fn(),
}

#[cfg(all(feature = "qemu_raspi5b", not(test)))]
fn documents() -> &'static [Document] {
    &[crate::apps::editor::DOCUMENT, crate::apps::notes::DOCUMENT]
}

#[cfg(all(not(feature = "qemu_raspi5b"), not(test)))]
fn documents() -> &'static [Document] {
    &[]
}

#[cfg(test)]
use tests::documents;

/// What is waiting for an answer.
static PENDING: Spinlock<Option<Ending>> = Spinlock::new(None);

/// The documents `ending` would take away that have unsaved work.
fn at_risk(ending: Ending) -> impl Iterator<Item = &'static Document> {
    documents()
        .iter()
        .filter(move |doc| match ending {
            Ending::Window(id) => crate::wm::window::get_title(id) == doc.title,
            _ => true,
        })
        .filter(|doc| !(doc.unsaved)().is_empty())
}

/// End it now, or ask first when work would be lost.
pub fn request(ending: Ending) {
    let names: Vec<String> = at_risk(ending).flat_map(|doc| (doc.unsaved)()).collect();
    if names.is_empty() {
        perform(ending);
        return;
    }
    // One question at a time: a second request only replaces what is ended.
    if PENDING.lock().replace(ending).is_none() {
        let message = alloc::format!("Save changes to {}?", names.join(", "));
        crate::wm::dialog::unsaved_changes(&message);
    }
}

/// The dialog's answer.
pub fn answer(choice: Choice) {
    let Some(ending) = PENDING.lock().take() else {
        return;
    };
    match choice {
        Choice::Cancel => return,
        Choice::Discard => at_risk(ending).for_each(|doc| (doc.discard)()),
        Choice::Save => {
            if let Some(why) = at_risk(ending).find_map(|doc| (doc.save)().err()) {
                crate::wm::notifications::error("Not saved", &why);
                return;
            }
        }
    }
    perform(ending);
}

fn perform(ending: Ending) {
    match ending {
        Ending::Window(id) => crate::wm::window::destroy(id),
        Ending::LogOut => crate::wm::lock::log_out_now(),
        #[cfg(target_arch = "aarch64")]
        Ending::Restart => crate::drivers::power::reset(),
        #[cfg(target_arch = "aarch64")]
        Ending::ShutDown => crate::drivers::power::shutdown(),
        #[cfg(not(target_arch = "aarch64"))]
        Ending::Restart | Ending::ShutDown => {}
    }
}

#[cfg(all(test, feature = "std"))]
mod tests;

#[cfg(all(test, not(feature = "std")))]
mod tests {
    pub(super) fn documents() -> &'static [super::Document] {
        &[]
    }
}
