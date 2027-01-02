//! Saves that the user hears about when they fail.

use crate::vfs::api as vfs;

/// Write `data` to `path` for the app `app`. A failure raises an error
/// notification; returns whether the file was written.
pub fn write_or_notify(app: &str, path: &str, data: &[u8]) -> bool {
    match vfs::write_file(path, data) {
        Ok(_) => true,
        Err(err) => {
            report_failure(app, path, &err);
            false
        }
    }
}

/// Tell the user, and the log, that `app` could not save `path`.
pub fn report_failure(app: &str, path: &str, err: &dyn core::fmt::Debug) {
    crate::println!("[{}] save {} failed: {:?}", app, path, err);
    let message = alloc::format!("Could not save {path} ({err:?})");
    crate::wm::notifications::error(app, &message);
}
