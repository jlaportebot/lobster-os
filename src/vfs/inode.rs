//! The contract between the file layer and a file system: [`FileSystem`],
//! [`InodeOps`] and the in-memory [`Inode`].
//!
//! Locking: the file layer holds the directory's I/O lock around every call
//! that names an entry (`lookup`, `create` .. `rename`, `readdir`), and the
//! inode's I/O lock around `setattr`, `read_page`, `prepare_write`,
//! `write_pages`, `truncate` and `flush_inode`. An implementation must not
//! take either lock itself.
//!
//! Durability, who writes what:
//! - Names are the file system's job. `create` .. `rename` must make entries,
//!   and the link counts and allocation that go with them, durable in an
//!   order that survives power loss, before or by [`FileSystem::sync`].
//! - Attributes and data are the core's job. It marks the inode
//!   ([`Inode::mark_dirty`], done by [`Inode::update_attr`]) on every change of
//!   attributes, size or link count, and calls `write_pages` and then
//!   [`InodeOps::flush_inode`] from `fsync`, `sync`, umount and the age-based
//!   write-back. A file system only has to implement `flush_inode`.

use crate::sync::spinlock::Spinlock;
use crate::vfs::cache::PageCache;
use crate::vfs::dentry::Dentry;
use crate::vfs::file::FileOps;
use crate::vfs::page::PAGE_SIZE;
use crate::vfs::page::{Page, PageCounts, PageData};
use crate::vfs::types::{Attr, Errno, FileKind, Result, Stat, StatFs, MAX_FILE_SIZE};
use crate::vfs::wait::SleepLock;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};

/// Sectors of 512 bytes in one page, for `st_blocks`.
const SECTORS_PER_PAGE: u64 = 8;

/// A device number for a new file system instance.
pub fn next_dev() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// One mounted volume.
pub trait FileSystem: Send + Sync {
    /// The root directory. Every call returns the same inode.
    fn root(&self) -> Result<Arc<Inode>>;
    fn statfs(&self) -> Result<StatFs>;
    /// Write out everything the file system holds back (the page cache has
    /// been written back before this is called).
    fn sync(&self) -> Result<()>;
    /// Whether a remembered name still holds, asked on every use. A tree
    /// whose entries come and go on their own, such as `/proc`, answers false
    /// when the process is gone (and for names it did not find).
    fn revalidate(&self, _dentry: &Dentry) -> bool {
        true
    }
}

/// What about an inode's metadata has not been flushed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dirt {
    /// Only its times.
    Time = 1,
    /// Attributes, size or link count.
    Attr = 2,
}

impl Dirt {
    fn between(before: &Attr, after: &Attr) -> Option<Dirt> {
        let timeless = Attr {
            atime: after.atime,
            mtime: after.mtime,
            ctime: after.ctime,
            ..*before
        };
        if before == after {
            None
        } else if timeless == *after {
            Some(Dirt::Time)
        } else {
            Some(Dirt::Attr)
        }
    }
}

/// Owner and permissions of an inode about to be created.
#[derive(Debug, Clone, Copy)]
pub struct NewNode {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

/// Attribute changes; `None` leaves a field alone. Size is changed with
/// truncate, not here.
#[derive(Debug, Clone, Copy, Default)]
pub struct SetAttr {
    pub mode: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub atime: Option<u64>,
    pub mtime: Option<u64>,
    pub ctime: Option<u64>,
}

impl SetAttr {
    pub fn apply(&self, attr: &mut Attr) {
        attr.mode = self.mode.unwrap_or(attr.mode);
        attr.uid = self.uid.unwrap_or(attr.uid);
        attr.gid = self.gid.unwrap_or(attr.gid);
        attr.atime = self.atime.unwrap_or(attr.atime);
        attr.mtime = self.mtime.unwrap_or(attr.mtime);
        attr.ctime = self.ctime.unwrap_or(attr.ctime);
    }
}

/// `renameat2` behaviour; the two flags exclude each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RenameMode {
    #[default]
    Replace,
    /// Fail with `EEXIST` when the target exists.
    NoReplace,
    /// Swap the two names, which must both exist.
    Exchange,
}

/// One entry reported by `readdir`.
#[derive(Debug, Clone, Copy)]
pub struct DirEntry<'a> {
    pub name: &'a [u8],
    pub ino: u64,
    pub kind: FileKind,
    /// Passing this back resumes the listing after this entry. Cookies of an
    /// entry never change while it exists and are greater than
    /// [`FIRST_COOKIE`].
    pub cookie: u64,
}

/// Cookies up to this one belong to `.` and `..`, which the file layer emits.
pub const FIRST_COOKIE: u64 = 2;

/// Operations on an inode. The defaults are the answers of an inode that is
/// not of the kind the operation needs.
pub trait InodeOps: Send + Sync + 'static {
    /// The implementation itself, for a file system that needs its own state
    /// back from a second inode (the other directory of a rename).
    fn as_any(&self) -> &dyn Any;
    /// Behaviour of an open file that is not plain cached data, as for a
    /// device or a generated file.
    fn open(&self, _inode: &Inode) -> Result<Option<Box<dyn FileOps>>> {
        Ok(None)
    }
    fn lookup(&self, _dir: &Inode, _name: &[u8]) -> Result<Arc<Inode>> {
        Err(Errno::ENOTDIR)
    }
    fn create(&self, _dir: &Inode, _name: &[u8], _new: NewNode) -> Result<Arc<Inode>> {
        Err(Errno::EPERM)
    }
    fn mkdir(&self, _dir: &Inode, _name: &[u8], _new: NewNode) -> Result<Arc<Inode>> {
        Err(Errno::EPERM)
    }
    /// Create a device node, FIFO or socket.
    fn mknod(
        &self,
        _dir: &Inode,
        _name: &[u8],
        _new: NewNode,
        _kind: FileKind,
        _rdev: u64,
    ) -> Result<Arc<Inode>> {
        Err(Errno::EPERM)
    }
    fn symlink(
        &self,
        _dir: &Inode,
        _name: &[u8],
        _new: NewNode,
        _target: &[u8],
    ) -> Result<Arc<Inode>> {
        Err(Errno::EPERM)
    }
    fn readlink(&self, _inode: &Inode) -> Result<Vec<u8>> {
        Err(Errno::EINVAL)
    }
    fn link(&self, _dir: &Inode, _name: &[u8], _target: &Arc<Inode>) -> Result<()> {
        Err(Errno::EPERM)
    }
    fn unlink(&self, _dir: &Inode, _name: &[u8]) -> Result<()> {
        Err(Errno::EPERM)
    }
    fn rmdir(&self, _dir: &Inode, _name: &[u8]) -> Result<()> {
        Err(Errno::EPERM)
    }
    /// Move `old` in `old_dir` to `new` in `new_dir`. The file layer has
    /// already checked types, emptiness aside, permissions and loops.
    fn rename(
        &self,
        _old_dir: &Inode,
        _old: &[u8],
        _new_dir: &Inode,
        _new: &[u8],
        _mode: RenameMode,
    ) -> Result<()> {
        Err(Errno::EPERM)
    }
    /// Call `emit` for each entry after `cookie` until it returns false.
    fn readdir(
        &self,
        _dir: &Inode,
        _cookie: u64,
        _emit: &mut dyn FnMut(DirEntry<'_>) -> bool,
    ) -> Result<()> {
        Err(Errno::ENOTDIR)
    }
    /// Change attributes, normally through [`Inode::update_attr`]; the core
    /// calls `flush_inode` later.
    fn setattr(&self, inode: &Inode, changes: &SetAttr) -> Result<()> {
        inode.update_attr(|attr| changes.apply(attr));
        Ok(())
    }
    /// Fill `data` (zeroed) with page `index`. Holes stay zero.
    fn read_page(&self, _inode: &Inode, _index: u64, _data: &mut PageData) -> Result<()> {
        Ok(())
    }
    /// Reserve space before a page is dirtied, so that a full volume fails
    /// the `write` and not the later write-back.
    fn prepare_write(&self, _inode: &Inode, _index: u64) -> Result<()> {
        Ok(())
    }
    /// Store the consecutive pages starting at page `first`. Bytes past the
    /// inode's size are not part of the file.
    fn write_pages(&self, _inode: &Inode, _first: u64, _pages: &[Arc<Page>]) -> Result<()> {
        Err(Errno::EIO)
    }
    /// The largest size a file of this file system can have.
    fn max_size(&self) -> u64 {
        MAX_FILE_SIZE
    }
    /// Release the storage past `size`, and zero the tail of the last block
    /// on the device: the cache only zeroes pages it holds.
    fn truncate(&self, _inode: &Inode, _size: u64) -> Result<()> {
        Ok(())
    }
    /// Persist the attributes (mode, owner, size, times, link count), after
    /// data has been written back.
    fn flush_inode(&self, _inode: &Inode) -> Result<()> {
        Ok(())
    }
    /// The last reference to the inode is gone; a file system frees the
    /// storage of an unlinked inode here.
    fn evict(&self, _inode: &Inode) {}
}

/// Where an inode's pages live.
#[derive(Clone)]
pub enum Backing {
    /// A device: pages are read in, written back and evicted.
    Disk,
    /// Nowhere else: pages are never evicted, and `counts` limits how many
    /// the whole file system may hold.
    Memory {
        counts: Arc<PageCounts>,
        max_pages: u64,
    },
}

/// The cached pages of one inode.
pub(crate) struct Mapping {
    pub(crate) backing: Backing,
    pub(crate) pages: Spinlock<BTreeMap<u64, Arc<Page>>>,
    pub(crate) error: Spinlock<WriteError>,
}

/// Failed write-backs. They are counted so that every open file hears of one,
/// not only the first to ask.
#[derive(Default)]
pub(crate) struct WriteError {
    pub(crate) count: u64,
    pub(crate) last: Option<Errno>,
    /// The count [`Inode::fsync`] has reported.
    pub(crate) reported: u64,
}

/// An inode in memory. There is one per `(dev, ino)`; file systems guarantee
/// that.
pub struct Inode {
    dev: u64,
    ino: u64,
    attr: Spinlock<Attr>,
    /// The strongest [`Dirt`] not yet flushed, 0 for none.
    pub(crate) meta: AtomicU8,
    pub(crate) ops: Box<dyn InodeOps>,
    /// Serialises data I/O on a file and changes to a directory.
    pub(crate) io: SleepLock<()>,
    pub(crate) mapping: Mapping,
    pub(crate) cache: Arc<PageCache>,
    pub(crate) me: Weak<Inode>,
}

impl Inode {
    pub fn new(
        (dev, ino): (u64, u64),
        attr: Attr,
        ops: Box<dyn InodeOps>,
        cache: Arc<PageCache>,
        backing: Backing,
    ) -> Arc<Inode> {
        Arc::new_cyclic(|me| Inode {
            dev,
            ino,
            attr: Spinlock::new(attr),
            meta: AtomicU8::new(0),
            ops,
            io: SleepLock::new(()),
            mapping: Mapping {
                backing,
                pages: Spinlock::new(BTreeMap::new()),
                error: Spinlock::new(WriteError::default()),
            },
            cache,
            me: me.clone(),
        })
    }

    pub fn dev(&self) -> u64 {
        self.dev
    }

    pub fn ino(&self) -> u64 {
        self.ino
    }

    /// The file system's operations, for one that needs its own node back.
    pub fn ops(&self) -> &dyn InodeOps {
        &*self.ops
    }

    pub fn attr(&self) -> Attr {
        *self.attr.lock()
    }

    /// Change the attributes and mark what changed for flushing.
    pub fn update_attr(&self, change: impl FnOnce(&mut Attr)) {
        let (before, after) = {
            let mut attr = self.attr.lock();
            let before = *attr;
            change(&mut attr);
            (before, *attr)
        };
        if let Some(kind) = Dirt::between(&before, &after) {
            self.mark_dirty(kind);
        }
    }

    /// Note that the file system has to flush this inode's metadata. A file
    /// system in memory has nothing to flush, and a removed file is not held
    /// back for metadata that dies with it.
    pub fn mark_dirty(&self, kind: Dirt) {
        if self.is_memory_backed() {
            return;
        }
        self.meta.fetch_max(kind as u8, Ordering::AcqRel);
        if self.attr().nlink != 0 {
            self.cache.add_dirty(self);
        } else if !self.has_dirty_pages() {
            self.cache.remove_dirty(self);
        }
    }

    /// The metadata change still to be flushed.
    pub fn dirt(&self) -> Option<Dirt> {
        match self.meta.load(Ordering::Acquire) {
            0 => None,
            1 => Some(Dirt::Time),
            _ => Some(Dirt::Attr),
        }
    }

    pub(crate) fn has_dirty_pages(&self) -> bool {
        self.mapping.pages.lock().values().any(|p| p.is_dirty())
    }

    pub fn kind(&self) -> FileKind {
        self.attr.lock().kind
    }

    pub fn size(&self) -> u64 {
        self.attr.lock().size
    }

    pub fn is_dir(&self) -> bool {
        self.kind() == FileKind::Directory
    }

    pub fn is_memory_backed(&self) -> bool {
        matches!(self.mapping.backing, Backing::Memory { .. })
    }

    pub fn stat(&self) -> Stat {
        let attr = self.attr();
        let blocks = match self.mapping.backing {
            Backing::Disk => attr.blocks,
            Backing::Memory { .. } => self.mapping.pages.lock().len() as u64 * SECTORS_PER_PAGE,
        };
        Stat {
            dev: self.dev,
            ino: self.ino,
            mode: attr.kind.mode_bits() | attr.mode,
            nlink: attr.nlink,
            uid: attr.uid,
            gid: attr.gid,
            rdev: attr.rdev,
            size: attr.size,
            blksize: PAGE_SIZE as u32,
            blocks,
            atime: attr.atime,
            mtime: attr.mtime,
            ctime: attr.ctime,
        }
    }
}

impl Drop for Inode {
    fn drop(&mut self) {
        self.ops.evict(self);
        let pages = core::mem::take(&mut *self.mapping.pages.lock());
        self.cache.forget(pages.values());
    }
}
