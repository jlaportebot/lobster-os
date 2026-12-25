//! The mount table, and [`Location`]: a name together with the mount it was
//! reached through.

use crate::sync::spinlock::Spinlock;
use crate::vfs::dentry::Dentry;
use crate::vfs::inode::{FileSystem, Inode};
use crate::vfs::types::{Errno, Result};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// Per-mount restrictions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MountFlags {
    pub read_only: bool,
    pub no_exec: bool,
    pub no_suid: bool,
}

/// One volume attached to the tree. Everything that uses a mount holds an
/// `Arc` to it, which is what makes it busy.
pub struct Mount {
    id: u64,
    pub fs: Arc<dyn FileSystem>,
    pub root: Arc<Dentry>,
    pub flags: MountFlags,
    /// Where it is attached; `None` for the root of the tree.
    on: Option<Location>,
}

impl Mount {
    fn new(
        fs: Arc<dyn FileSystem>,
        root: Arc<Dentry>,
        flags: MountFlags,
        on: Option<Location>,
    ) -> Arc<Mount> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Arc::new(Mount {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            fs,
            root,
            flags,
            on,
        })
    }

    fn is_on(&self, mnt: u64, dentry: &Dentry) -> bool {
        self.on
            .as_ref()
            .is_some_and(|on| on.mnt.id == mnt && on.dentry.id() == dentry.id())
    }

    /// Check that writing is allowed here.
    ///
    /// # Errors
    /// `EROFS` on a read-only mount.
    pub fn require_writable(&self) -> Result<()> {
        if self.flags.read_only {
            Err(Errno::EROFS)
        } else {
            Ok(())
        }
    }
}

/// A place in the tree.
#[derive(Clone)]
pub struct Location {
    pub mnt: Arc<Mount>,
    pub dentry: Arc<Dentry>,
}

impl Location {
    /// The inode here.
    ///
    /// # Errors
    /// `ENOENT` when the name does not exist.
    pub fn inode(&self) -> Result<&Arc<Inode>> {
        self.dentry.inode().ok_or(Errno::ENOENT)
    }

    pub fn same_place(&self, other: &Location) -> bool {
        self.mnt.id == other.mnt.id && self.dentry.id() == other.dentry.id()
    }

    /// The mount's root location.
    fn root_of(mnt: Arc<Mount>) -> Location {
        let dentry = mnt.root.clone();
        Location { mnt, dentry }
    }
}

/// All mounts. The first is the root of the tree.
pub struct MountTable {
    mounts: Spinlock<Vec<Arc<Mount>>>,
}

impl MountTable {
    pub fn new(root_fs: Arc<dyn FileSystem>, flags: MountFlags) -> Result<Self> {
        let dentry = Dentry::root(root_fs.root()?);
        let root = Mount::new(root_fs, dentry, flags, None);
        Ok(MountTable {
            mounts: Spinlock::new(alloc::vec![root]),
        })
    }

    pub fn root(&self) -> Location {
        Location::root_of(self.mounts.lock()[0].clone())
    }

    /// What is visible at `at`: the root of the newest mount stacked there,
    /// or `at` itself.
    pub fn top(&self, mut at: Location) -> Location {
        let mounts = self.mounts.lock();
        while let Some(mnt) = mounts.iter().find(|m| m.is_on(at.mnt.id, &at.dentry)) {
            at = Location::root_of(mnt.clone());
        }
        at
    }

    pub fn is_mount_point(&self, at: &Location) -> bool {
        let mounts = self.mounts.lock();
        mounts.iter().any(|m| m.is_on(at.mnt.id, &at.dentry))
    }

    /// The directory a mount root was attached on, through stacked mounts;
    /// any other location is returned as it is.
    pub fn covered(&self, mut at: Location) -> Location {
        while at.dentry.parent().is_none() {
            match &at.mnt.on {
                Some(on) => at = on.clone(),
                None => break,
            }
        }
        at
    }

    /// `..` from `at`, never leaving `root`.
    pub fn parent(&self, at: &Location, root: &Location) -> Location {
        if at.same_place(root) {
            return self.top(at.clone());
        }
        let here = self.covered(at.clone());
        match here.dentry.parent() {
            Some(dentry) if !here.same_place(root) => {
                let mnt = here.mnt;
                self.top(Location { mnt, dentry })
            }
            _ => self.top(here),
        }
    }

    /// Attach `fs` on the directory `target`.
    ///
    /// # Errors
    /// `ENOTDIR` when `target` is not a directory.
    pub fn attach(
        &self,
        target: Location,
        fs: Arc<dyn FileSystem>,
        flags: MountFlags,
    ) -> Result<()> {
        if !target.inode()?.is_dir() {
            return Err(Errno::ENOTDIR);
        }
        let inode = fs.root()?;
        // A file system mounted again shares its tree of names: one dentry
        // per name, however it is reached.
        let shown = self.all().into_iter().find_map(|m| {
            let same = m.root.inode().is_some_and(|i| Arc::ptr_eq(i, &inode));
            same.then(|| m.root.clone())
        });
        let root = shown.unwrap_or_else(|| Dentry::root(inode));
        let mnt = Mount::new(fs, root, flags, Some(target));
        self.mounts.lock().push(mnt);
        Ok(())
    }

    /// Whether some mount still shows the tree under `root`.
    pub fn shows(&self, root: &Arc<Dentry>) -> bool {
        let mounts = self.mounts.lock();
        mounts.iter().any(|m| Arc::ptr_eq(&m.root, root))
    }

    /// Detach the mount whose root `at` is and hand it back.
    ///
    /// # Errors
    /// `EINVAL` when `at` is not a mount's root, `EBUSY` when the mount is in
    /// use or is the root of the tree.
    pub fn detach(&self, at: Location) -> Result<Arc<Mount>> {
        if at.dentry.id() != at.mnt.root.id() {
            return Err(Errno::EINVAL);
        }
        if at.mnt.on.is_none() {
            return Err(Errno::EBUSY);
        }
        let mut mounts = self.mounts.lock();
        let index = mounts
            .iter()
            .position(|m| m.id == at.mnt.id)
            .ok_or(Errno::EINVAL)?;
        // One reference is the table's, one is `at`.
        if Arc::strong_count(&at.mnt) > usize::MAX - 1 {
            return Err(Errno::EBUSY);
        }
        Ok(mounts.remove(index))
    }

    /// Every mount, oldest first.
    pub fn all(&self) -> Vec<Arc<Mount>> {
        self.mounts.lock().clone()
    }
}
