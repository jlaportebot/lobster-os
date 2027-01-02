//! `tmpfs`: a file system that lives in memory. File data exists only in the
//! page cache, holes take no space, and both pages and inodes are limited.

mod dir;

use crate::vfs::cache::PageCache;
use crate::vfs::inode::{next_dev, Backing, FileSystem, Inode, InodeOps, NewNode};
use crate::vfs::page::{PageCounts, PAGE_SIZE};
use crate::vfs::types::{Attr, Errno, FileKind, Result, StatFs, NAME_MAX};
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicU64, Ordering};
use dir::DirNode;

/// `f_type` of tmpfs on Linux.
const TMPFS_MAGIC: u64 = 0x0102_1994;
/// Inode number of the root.
const ROOT_INO: u64 = 1;

/// Size limits of one instance.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub pages: u64,
    pub inodes: u64,
}

/// State shared by every inode of one instance.
struct Shared {
    dev: u64,
    cache: Arc<PageCache>,
    counts: Arc<PageCounts>,
    limits: Limits,
    next_ino: AtomicU64,
    live_inodes: AtomicU64,
}

impl Shared {
    /// Take one inode from the limit and give it a number.
    fn reserve_ino(&self) -> Result<u64> {
        if self.live_inodes.fetch_add(1, Ordering::Relaxed) >= self.limits.inodes {
            self.live_inodes.fetch_sub(1, Ordering::Relaxed);
            return Err(Errno::ENOSPC);
        }
        Ok(self.next_ino.fetch_add(1, Ordering::Relaxed))
    }

    fn build(self: &Arc<Self>, ino: u64, attr: Attr, body: Body) -> Arc<Inode> {
        let backing = Backing::Memory {
            counts: self.counts.clone(),
            max_pages: self.limits.pages,
        };
        let node = Box::new(TmpNode {
            shared: self.clone(),
            body,
        });
        Inode::new((self.dev, ino), attr, node, self.cache.clone(), backing)
    }
}

/// What a tmpfs inode holds besides its attributes and pages.
enum Body {
    Directory(DirNode),
    Symlink(Vec<u8>),
    /// Regular files, devices, FIFOs and sockets.
    Other,
}

struct TmpNode {
    shared: Arc<Shared>,
    body: Body,
}

impl TmpNode {
    fn make(&self, kind: FileKind, new: NewNode, body: Body, rdev: u64) -> Result<Arc<Inode>> {
        let ino = self.shared.reserve_ino()?;
        let mut attr = Attr::new(kind, new.mode, new.uid, new.gid, self.shared.cache.now());
        attr.rdev = rdev;
        if let Body::Symlink(target) = &body {
            attr.size = target.len() as u64;
        }
        Ok(self.shared.build(ino, attr, body))
    }
}

impl InodeOps for TmpNode {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn lookup(&self, _dir: &Inode, name: &[u8]) -> Result<Arc<Inode>> {
        self.dir()?.get(name)
    }

    fn create(&self, dir: &Inode, name: &[u8], new: NewNode) -> Result<Arc<Inode>> {
        self.add(dir, name, || {
            self.make(FileKind::Regular, new, Body::Other, 0)
        })
    }

    fn mkdir(&self, dir: &Inode, name: &[u8], new: NewNode) -> Result<Arc<Inode>> {
        self.add(dir, name, || {
            let body = Body::Directory(DirNode::new());
            self.make(FileKind::Directory, new, body, 0)
        })
    }

    fn mknod(
        &self,
        dir: &Inode,
        name: &[u8],
        new: NewNode,
        kind: FileKind,
        rdev: u64,
    ) -> Result<Arc<Inode>> {
        self.add(dir, name, || self.make(kind, new, Body::Other, rdev))
    }

    fn symlink(&self, dir: &Inode, name: &[u8], new: NewNode, target: &[u8]) -> Result<Arc<Inode>> {
        self.add(dir, name, || {
            let body = Body::Symlink(target.to_vec());
            self.make(FileKind::Symlink, new, body, 0)
        })
    }

    fn readlink(&self, _inode: &Inode) -> Result<Vec<u8>> {
        match &self.body {
            Body::Symlink(target) => Ok(target.clone()),
            _ => Err(Errno::EINVAL),
        }
    }

    fn link(&self, dir: &Inode, name: &[u8], target: &Arc<Inode>) -> Result<()> {
        self.link_entry(dir, name, target)
    }

    fn unlink(&self, dir: &Inode, name: &[u8]) -> Result<()> {
        self.unlink_entry(dir, name)
    }

    fn rmdir(&self, dir: &Inode, name: &[u8]) -> Result<()> {
        self.rmdir_entry(dir, name)
    }

    fn rename(
        &self,
        old_dir: &Inode,
        old: &[u8],
        new_dir: &Inode,
        new: &[u8],
        mode: crate::vfs::inode::RenameMode,
    ) -> Result<()> {
        self.rename_entry((old_dir, old), (new_dir, new), mode)
    }

    fn readdir(
        &self,
        _dir: &Inode,
        cookie: u64,
        emit: &mut dyn FnMut(crate::vfs::inode::DirEntry<'_>) -> bool,
    ) -> Result<()> {
        self.dir()?.list(cookie, emit);
        Ok(())
    }

    fn evict(&self, _inode: &Inode) {
        self.shared.live_inodes.fetch_sub(1, Ordering::Relaxed);
    }
}

/// One tmpfs instance.
pub struct TmpFs {
    shared: Arc<Shared>,
    root: Arc<Inode>,
}

impl TmpFs {
    /// An empty file system whose root is owned by `root:root` with `mode`.
    pub fn new(cache: Arc<PageCache>, limits: Limits, mode: u32) -> Arc<TmpFs> {
        let shared = Arc::new(Shared {
            dev: next_dev(),
            cache,
            counts: Arc::new(PageCounts::default()),
            limits,
            next_ino: AtomicU64::new(ROOT_INO + 1),
            live_inodes: AtomicU64::new(1),
        });
        let attr = Attr::new(FileKind::Directory, mode, 0, 0, shared.cache.now());
        let body = Body::Directory(DirNode::new());
        let root = shared.build(ROOT_INO, attr, body);
        Arc::new(TmpFs { shared, root })
    }
}

impl FileSystem for TmpFs {
    fn root(&self) -> Result<Arc<Inode>> {
        Ok(self.root.clone())
    }

    fn statfs(&self) -> Result<StatFs> {
        let limits = self.shared.limits;
        let used = self.shared.counts.resident.load(Ordering::Relaxed);
        let inodes = self.shared.live_inodes.load(Ordering::Relaxed);
        let free = limits.pages.saturating_sub(used);
        Ok(StatFs {
            magic: TMPFS_MAGIC,
            bsize: PAGE_SIZE as u64,
            blocks: limits.pages,
            bfree: free,
            bavail: free,
            files: limits.inodes,
            ffree: limits.inodes.saturating_sub(inodes),
            namelen: NAME_MAX as u64,
        })
    }

    fn sync(&self) -> Result<()> {
        Ok(())
    }
}

impl Drop for TmpFs {
    /// Empties the tree from the top with a list of its own: letting each
    /// directory drop its children would recurse once per level.
    fn drop(&mut self) {
        let mut pending = alloc::vec![self.root.clone()];
        while let Some(inode) = pending.pop() {
            if let Some(node) = inode.ops().as_any().downcast_ref::<TmpNode>() {
                if let Body::Directory(dir) = &node.body {
                    pending.extend(dir.drain());
                }
            }
        }
    }
}
