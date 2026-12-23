//! Reading a file that the caller will later save back to the same path.

use crate::fs::vfs::{self, VfsError};
use alloc::vec::Vec;

/// Read `path` for editing. `Ok(None)` means nothing exists there: the only
/// case in which an app may bind an empty document to the path, because
/// after any other failure a save would erase a file the user still has.
///
/// # Errors
/// Whatever stops an existing file from being read in full.
pub fn read_for_edit(path: &str) -> Result<Option<Vec<u8>>, VfsError> {
    if let Some(rel) = path.strip_prefix("/share/") {
        use crate::drivers::lobster_share::{stat_checked, StatError};
        match stat_checked(rel) {
            Err(StatError::NotFound) => return Ok(None),
            Err(StatError::Failed) => return Err(VfsError::IOError),
            Ok(_) => {}
        }
    } else {
        match vfs::resolve_path(path) {
            Err(VfsError::NotFound) => return Ok(None),
            Err(err) => return Err(err),
            // `read_file` ignores a failed disk load and returns no bytes.
            Ok(id) => vfs::hydrate_node(id)?,
        }
    }
    vfs::read_file(path).map(Some)
}
