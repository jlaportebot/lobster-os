//! The [`InodeOps`] of an ext2 inode.

use super::layout::FAST_SYMLINK_LEN;
use super::names::{Held, New};
use super::volume::{Shared, Stage, Volume};
use crate::vfs::inode::{DirEntry, Inode, InodeOps, NewNode, RenameMode, SetAttr};
use crate::vfs::page::{Page, PageData};
use crate::vfs::types::{Errno, FileKind, Result};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

pub struct Ext2Node {
    pub fs: Arc<Shared>,
    pub ino: u32,
}

/// The number of an inode of this volume.
pub fn number(inode: &Inode) -> u32 {
    inode.ino() as u32
}

impl Ext2Node {
    /// Run a change under the volume lock. What it puts in `Held` is dropped
    /// after the lock.
    fn change<T>(
        &self,
        run: impl FnOnce(&Arc<Shared>, &mut Volume, &mut Held) -> Result<T>,
    ) -> Result<T> {
        let mut held = Held::new();
        let mut volume = self.fs.volume.lock();
        volume.begin()?;
        let result = run(&self.fs, &mut volume, &mut held);
        drop(volume);
        result
    }

    fn make(&self, dir: &Inode, name: &[u8], new: NewNode, what: New<'_>) -> Result<Arc<Inode>> {
        self.change(|fs, volume, held| volume.create(fs, dir, name, new, what, held))
    }
}

impl InodeOps for Ext2Node {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn lookup(&self, dir: &Inode, name: &[u8]) -> Result<Arc<Inode>> {
        let mut volume = self.fs.volume.lock();
        let ino = volume.with_dir(dir, |d| d.find(name))?.ino;
        self.fs.inode(&mut volume, ino)
    }

    fn create(&self, dir: &Inode, name: &[u8], new: NewNode) -> Result<Arc<Inode>> {
        self.make(dir, name, new, New::Node(FileKind::Regular, 0))
    }

    fn mkdir(&self, dir: &Inode, name: &[u8], new: NewNode) -> Result<Arc<Inode>> {
        self.make(dir, name, new, New::Node(FileKind::Directory, 0))
    }

    fn mknod(
        &self,
        dir: &Inode,
        name: &[u8],
        new: NewNode,
        kind: FileKind,
        rdev: u64,
    ) -> Result<Arc<Inode>> {
        self.make(dir, name, new, New::Node(kind, rdev))
    }

    fn symlink(&self, dir: &Inode, name: &[u8], new: NewNode, target: &[u8]) -> Result<Arc<Inode>> {
        self.make(dir, name, new, New::Symlink(target))
    }

    fn readlink(&self, inode: &Inode) -> Result<Vec<u8>> {
        if inode.kind() != FileKind::Symlink {
            return Err(Errno::EINVAL);
        }
        let len = inode.size() as usize;
        self.fs.volume.lock().read_link(self.ino, len)
    }

    fn link(&self, dir: &Inode, name: &[u8], target: &Arc<Inode>) -> Result<()> {
        self.change(|_, volume, _| volume.link(dir, name, target))
    }

    fn unlink(&self, dir: &Inode, name: &[u8]) -> Result<()> {
        self.change(|fs, volume, held| volume.remove(fs, dir, name, false, held))
    }

    fn rmdir(&self, dir: &Inode, name: &[u8]) -> Result<()> {
        self.change(|fs, volume, held| volume.remove(fs, dir, name, true, held))
    }

    fn rename(
        &self,
        old_dir: &Inode,
        old: &[u8],
        new_dir: &Inode,
        new: &[u8],
        mode: RenameMode,
    ) -> Result<()> {
        self.change(|fs, volume, held| {
            volume.rename(fs, (old_dir, old), (new_dir, new), mode, held)
        })
    }

    fn readdir(
        &self,
        dir: &Inode,
        cookie: u64,
        emit: &mut dyn FnMut(DirEntry<'_>) -> bool,
    ) -> Result<()> {
        self.fs.volume.lock().list(dir, cookie, emit)
    }

    fn setattr(&self, inode: &Inode, changes: &SetAttr) -> Result<()> {
        self.change(|_, volume, _| {
            inode.update_attr(|attr| changes.apply(attr));
            volume.put_inode(inode, Stage::Early)?;
            volume.disk.store.commit()
        })
    }

    fn read_page(&self, _inode: &Inode, index: u64, data: &mut PageData) -> Result<()> {
        self.fs.volume.lock().read_page(self.ino, index, data)
    }

    fn prepare_write(&self, inode: &Inode, index: u64) -> Result<()> {
        self.change(|_, volume, _| volume.reserve(number(inode), index))
    }

    fn write_pages(&self, inode: &Inode, first: u64, pages: &[Arc<Page>]) -> Result<()> {
        self.change(|_, volume, _| volume.write_pages(inode, first, pages))
    }

    fn max_size(&self) -> u64 {
        self.fs.max_file_size
    }

    fn truncate(&self, inode: &Inode, size: u64) -> Result<()> {
        self.change(|_, volume, _| volume.truncate(inode, size))
    }

    fn flush_inode(&self, inode: &Inode) -> Result<()> {
        self.fs.volume.lock().flush_inode(inode)
    }

    fn evict(&self, inode: &Inode) {
        let mut volume = self.fs.volume.lock();
        if self.fs.retire(self.ino) {
            // A failure leaves the store refusing writes; nothing to report to.
            let _ = volume.evict(inode);
        }
    }
}

/// Whether a symlink target of `len` bytes is kept in the inode.
pub fn is_fast_link(len: usize) -> bool {
    len < FAST_SYMLINK_LEN
}
