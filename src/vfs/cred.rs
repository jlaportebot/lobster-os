//! Who is asking: user and group identity, the capabilities that override
//! permission bits, and the access check itself (Linux `generic_permission`).

use crate::vfs::types::{Attr, Errno, FileKind, Result, S_ISVTX, S_IXANY};
use alloc::vec::Vec;

/// Wanted access: read.
pub const MAY_READ: u32 = 4;
/// Wanted access: write.
pub const MAY_WRITE: u32 = 2;
/// Wanted access: execute, or search for a directory.
pub const MAY_EXEC: u32 = 1;

/// The credentials a request runs with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cred {
    pub uid: u32,
    pub gid: u32,
    /// Supplementary groups.
    pub groups: Vec<u32>,
    /// `CAP_DAC_OVERRIDE`: pass read, write and directory search checks.
    pub dac_override: bool,
    /// `CAP_FOWNER`: act as the owner of any file.
    pub fowner: bool,
    /// `CAP_CHOWN`: give files away.
    pub chown: bool,
    /// `CAP_FSETID`: keep set-id bits on write and chmod.
    pub fsetid: bool,
}

impl Cred {
    /// The superuser, with every capability.
    pub fn root() -> Self {
        Cred {
            uid: 0,
            gid: 0,
            groups: Vec::new(),
            dac_override: true,
            fowner: true,
            chown: true,
            fsetid: true,
        }
    }

    /// An ordinary user without capabilities.
    pub fn user(uid: u32, gid: u32) -> Self {
        Cred {
            uid,
            gid,
            groups: Vec::new(),
            dac_override: false,
            fowner: false,
            chown: false,
            fsetid: false,
        }
    }

    /// Whether `gid` is the primary or a supplementary group.
    pub fn in_group(&self, gid: u32) -> bool {
        self.gid == gid || self.groups.contains(&gid)
    }

    /// Whether this caller may act as the owner of a file owned by `uid`.
    pub fn is_owner(&self, uid: u32) -> bool {
        self.uid == uid || self.fowner
    }

    /// Check that `mask` (`MAY_*`) is allowed on an inode with `attr`.
    ///
    /// # Errors
    /// `EACCES` when a wanted bit is missing and no capability overrides it.
    pub fn access(&self, attr: &Attr, mask: u32) -> Result<()> {
        let shift = if self.uid == attr.uid {
            6
        } else if self.in_group(attr.gid) {
            3
        } else {
            0
        };
        if mask & !(attr.mode >> shift) & 7 == 0 || self.overrides(attr, mask) {
            return Ok(());
        }
        Err(Errno::EACCES)
    }

    /// Whether `CAP_DAC_OVERRIDE` grants `mask`: everything on directories,
    /// and on other files all but executing one with no execute bit.
    fn overrides(&self, attr: &Attr, mask: u32) -> bool {
        self.dac_override
            && (attr.kind == FileKind::Directory
                || mask & MAY_EXEC == 0
                || attr.mode & S_IXANY != 0)
    }

    /// The sticky-directory rule: in such a directory only the owner of the
    /// file or of the directory may remove or rename it.
    ///
    /// # Errors
    /// `EPERM` when the rule forbids it.
    pub fn may_delete(&self, dir: &Attr, victim: &Attr) -> Result<()> {
        if dir.mode & S_ISVTX == 0 || self.is_owner(victim.uid) || self.uid == dir.uid {
            return Ok(());
        }
        Err(Errno::EPERM)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attr(kind: FileKind, mode: u32) -> Attr {
        Attr::new(kind, mode, 100, 200, 0)
    }

    #[test]
    fn only_the_matching_class_of_bits_counts() {
        let file = attr(FileKind::Regular, 0o047);
        assert_eq!(
            Cred::user(100, 1).access(&file, MAY_READ),
            Err(Errno::EACCES)
        );
        assert_eq!(Cred::user(1, 200).access(&file, MAY_READ), Ok(()));
        assert_eq!(
            Cred::user(1, 200).access(&file, MAY_WRITE),
            Err(Errno::EACCES)
        );
        assert_eq!(Cred::user(1, 1).access(&file, MAY_WRITE), Ok(()));
    }

    #[test]
    fn supplementary_groups_count() {
        let mut cred = Cred::user(1, 1);
        cred.groups.push(200);
        assert_eq!(
            cred.access(&attr(FileKind::Regular, 0o040), MAY_READ),
            Ok(())
        );
    }

    #[test]
    fn root_cannot_execute_a_file_without_an_execute_bit() {
        let root = Cred::root();
        let file = attr(FileKind::Regular, 0);
        assert_eq!(root.access(&file, MAY_READ | MAY_WRITE), Ok(()));
        assert_eq!(root.access(&file, MAY_EXEC), Err(Errno::EACCES));
        assert_eq!(
            root.access(&attr(FileKind::Regular, 0o001), MAY_EXEC),
            Ok(())
        );
        assert_eq!(root.access(&attr(FileKind::Directory, 0), MAY_EXEC), Ok(()));
    }

    #[test]
    fn sticky_directory_protects_other_users_files() {
        let dir = attr(FileKind::Directory, 0o1777);
        let victim = Attr::new(FileKind::Regular, 0o666, 300, 300, 0);
        assert_eq!(
            Cred::user(1, 1).may_delete(&dir, &victim),
            Err(Errno::EPERM)
        );
        assert_eq!(Cred::user(300, 1).may_delete(&dir, &victim), Ok(()));
        assert_eq!(Cred::user(100, 1).may_delete(&dir, &victim), Ok(()));
        assert_eq!(Cred::root().may_delete(&dir, &victim), Ok(()));
    }
}
