//! The file layer (ADR 0003, step K5): a Linux-like VFS over [`inode`]
//! traits, with a page cache, a name cache, mounts and `tmpfs`. Nothing else
//! in the kernel uses it yet.
//!
//! # Lock order
//! A lock may be taken only while locks above it in this list are held. The
//! first four are [`wait::SleepLock`]s and may be held across device I/O; the
//! rest are spinlocks and may not.
//!
//! 1. `File` cursor.
//! 2. `Vfs::rename_lock` (renames between two directories).
//! 3. Directory I/O locks: an ancestor before its descendant, otherwise by
//!    inode number. A file's I/O lock comes after its directory's. No two
//!    file I/O locks are ever held together.
//! 4. Page lock (the contents of one `Page`).
//! 5. One of: a mapping's page map, a directory's entry map (`tmpfs`), a
//!    dentry's position.
//! 6. Leaves, none held while taking another: inode attributes, the page
//!    cache's lists, the name cache, the mount table.
//!
//! Two consequences the code relies on: the page cache writes inodes back
//! only from [`cache::PageCache::balance`] and the explicit sync calls, which
//! run with no inode I/O lock held; and no spinlock is held where an
//! `Arc<Inode>` can lose its last reference, because that runs the file
//! system's `evict`.
//!
//! # Before four cores
//! - [`wait::SleepLock`] must sleep, and every spinlock here (name cache,
//!   cache state, mount table, attributes) needs preemption off.
//! - Mounting takes no directory lock: a mount can race onto a directory that
//!   is being removed or renamed, and `umount` can race a new walk into it.
//! - Exchange moves its two names in two steps; lockless lookups can see both
//!   on one inode. A rename sequence count is needed.
//! - The name cache and the page lists are walked in places under one
//!   spinlock.
//! - Eviction inside one inode's I/O lock may drop the last reference of
//!   another and run its `evict`.
//! - `alloc_page` cannot write dirty pages back before `ENOMEM`.

pub mod api;
pub mod attr;
pub mod cache;
pub mod cred;
pub mod dentry;
pub mod devfs;
// The disk drivers it sits on exist only on the target architecture.
#[cfg(target_arch = "aarch64")]
pub mod ext2;
pub mod fdtable;
pub mod file;
pub mod fileops;
pub mod inode;
pub mod mount;
pub mod ns;
pub mod open;
pub mod page;
pub mod pageio;
pub mod path;
pub mod procfs;
pub mod rename;
pub mod sysfs;
pub mod tmpfs;
pub mod types;
pub mod userbuf;
pub mod wait;

#[cfg(test)]
mod tests;

use crate::vfs::cache::PageCache;
use crate::vfs::cred::Cred;
use crate::vfs::dentry::DentryCache;
use crate::vfs::inode::FileSystem;
use crate::vfs::mount::{MountFlags, MountTable};
use crate::vfs::path::{Ctx, PathAt, DEFAULT_UMASK};
use crate::vfs::types::Result;
use crate::vfs::wait::SleepLock;
use alloc::sync::Arc;

/// Names the cache holds before it drops unreferenced ones.
pub const DEFAULT_DENTRY_LIMIT: usize = 4096;

/// One file tree: its mounts and caches. There is no global; whoever owns the
/// tree passes it around.
pub struct Vfs {
    pub(crate) mounts: MountTable,
    pub(crate) dcache: DentryCache,
    pub cache: Arc<PageCache>,
    pub(crate) rename_lock: SleepLock<()>,
}

impl Vfs {
    /// A tree whose root is `root`.
    pub fn new(
        cache: Arc<PageCache>,
        root: Arc<dyn FileSystem>,
        flags: MountFlags,
        dentry_limit: usize,
    ) -> Result<Vfs> {
        Ok(Vfs {
            mounts: MountTable::new(root, flags)?,
            dcache: DentryCache::new(dentry_limit),
            cache,
            rename_lock: SleepLock::new(()),
        })
    }

    /// A context at the root of the tree.
    pub fn context(&self, cred: Cred) -> Ctx {
        let root = self.mounts.root();
        Ctx {
            cred,
            umask: DEFAULT_UMASK,
            cwd: root.clone(),
            root,
        }
    }

    /// Mount `fs` on the directory `at`. Whether the caller may is for the
    /// system call to check.
    pub fn mount(
        &self,
        ctx: &Ctx,
        at: PathAt<'_>,
        fs: Arc<dyn FileSystem>,
        flags: MountFlags,
    ) -> Result<()> {
        let target = self.resolve(ctx, at, true)?;
        self.mounts.attach(target, fs, flags)
    }

    /// Unmount the volume whose root is at `at`, after syncing it. Nothing
    /// is forgotten unless the mount really goes, and the names of the file
    /// system only with its last mount.
    ///
    /// # Errors
    /// `EBUSY` while anything holds a place in it, `EINVAL` when `at` is not
    /// a mount, or the failure to write it out (it then stays mounted).
    pub fn umount(&self, ctx: &Ctx, at: PathAt<'_>) -> Result<()> {
        let found = self.resolve(ctx, at, true)?;
        let dev = found.inode()?.dev();
        self.sync_volume(dev, &*found.mnt.fs)?;
        let gone = self.mounts.detach(found)?;
        if !self.mounts.shows(&gone.root) {
            self.dcache.purge(dev);
        }
        Ok(())
    }

    fn sync_volume(&self, dev: u64, fs: &dyn FileSystem) -> Result<()> {
        self.cache.sync_dev(dev)?;
        fs.sync()
    }

    /// Write back everything of every mounted volume.
    ///
    /// # Errors
    /// The first failure; the other volumes are still written.
    pub fn sync(&self) -> Result<()> {
        let mut first = Ok(());
        for mount in self.mounts.all() {
            let result = mount
                .root
                .inode()
                .map_or(Ok(()), |root| self.sync_volume(root.dev(), &*mount.fs));
            first = first.and(result);
        }
        first
    }
}
