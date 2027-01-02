//! A one-file "disk" behind the page cache, for watching what the cache reads
//! and writes.

use crate::sync::spinlock::Spinlock;
use crate::vfs::cache::PageCache;
use crate::vfs::cred::Cred;
use crate::vfs::file::File;
use crate::vfs::inode::FileSystem;
use crate::vfs::inode::{Backing, Inode, InodeOps};
use crate::vfs::mount::MountFlags;
use crate::vfs::page::{HeapFrames, Page, PageData, PAGE_SIZE};
use crate::vfs::path::Ctx;
use crate::vfs::types::StatFs;
use crate::vfs::types::{Attr, Clock, Errno, FileKind, Result};
use crate::vfs::Vfs;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// A clock that moves only when told to.
#[derive(Default)]
pub struct TestClock(pub AtomicU64);

impl Clock for TestClock {
    fn now_ns(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// What the device holds and what was asked of it.
#[derive(Default)]
pub struct Device {
    pub blocks: BTreeMap<u64, Vec<u8>>,
    pub reads: Vec<u64>,
    pub writes: Vec<(u64, usize)>,
    pub fail_reads: bool,
    pub fail_writes: bool,
    /// Pages that may be reserved before the volume is full.
    pub space: Option<u64>,
    pub flushed: u64,
    /// Calls of `write_pages`, failed ones included.
    pub attempts: u64,
    pub fail_truncates: bool,
}

struct DiskFile(Arc<Spinlock<Device>>);

impl InodeOps for DiskFile {
    fn as_any(&self) -> &dyn core::any::Any {
        self
    }

    fn read_page(&self, _inode: &Inode, index: u64, data: &mut PageData) -> Result<()> {
        let mut device = self.0.lock();
        if device.fail_reads {
            return Err(Errno::EIO);
        }
        device.reads.push(index);
        if let Some(block) = device.blocks.get(&index) {
            data.copy_from_slice(block);
        }
        Ok(())
    }

    fn prepare_write(&self, _inode: &Inode, index: u64) -> Result<()> {
        let device = self.0.lock();
        match device.space {
            Some(pages) if index >= pages => Err(Errno::ENOSPC),
            _ => Ok(()),
        }
    }

    fn write_pages(&self, _inode: &Inode, first: u64, pages: &[Arc<Page>]) -> Result<()> {
        let mut device = self.0.lock();
        device.attempts += 1;
        if device.fail_writes {
            return Err(Errno::EIO);
        }
        device.writes.push((first, pages.len()));
        for (i, page) in pages.iter().enumerate() {
            let block = page.read(|data| data.to_vec());
            device.blocks.insert(first + i as u64, block);
        }
        Ok(())
    }

    fn truncate(&self, _inode: &Inode, size: u64) -> Result<()> {
        let mut device = self.0.lock();
        if device.fail_truncates {
            return Err(Errno::EIO);
        }
        let page = PAGE_SIZE as u64;
        device.blocks.split_off(&size.div_ceil(page));
        if let Some(block) = device.blocks.get_mut(&(size / page)) {
            block[(size % page) as usize..].fill(0);
        }
        Ok(())
    }

    fn flush_inode(&self, _inode: &Inode) -> Result<()> {
        self.0.lock().flushed += 1;
        Ok(())
    }
}

pub struct Disk {
    pub cache: Arc<PageCache>,
    pub clock: Arc<TestClock>,
}

impl Disk {
    /// A cache of `limit` pages backed by `frames` frames.
    pub fn new(limit: u64, frames: usize) -> Self {
        let clock = Arc::new(TestClock::default());
        let cache = PageCache::with_limit(
            alloc::boxed::Box::new(HeapFrames::new(frames)),
            clock.clone(),
            limit * PAGE_SIZE as u64,
        );
        Disk { cache, clock }
    }

    /// A file of `size` bytes whose page `n` is filled with the byte `n + 1`.
    pub fn file(&self, ino: u64, size: u64) -> (Arc<Inode>, Arc<Spinlock<Device>>) {
        let mut device = Device::default();
        for index in 0..size.div_ceil(PAGE_SIZE as u64) {
            let mut block = alloc::vec![index as u8 + 1; PAGE_SIZE];
            let end = (size - index * PAGE_SIZE as u64).min(PAGE_SIZE as u64);
            block[end as usize..].fill(0);
            device.blocks.insert(index, block);
        }
        let device = Arc::new(Spinlock::new(device));
        let mut attr = Attr::new(FileKind::Regular, 0o644, 0, 0, 0);
        attr.size = size;
        let ops = alloc::boxed::Box::new(DiskFile(device.clone()));
        let inode = Inode::new((99, ino), attr, ops, self.cache.clone(), Backing::Disk);
        (inode, device)
    }
}

/// A volume whose root is the one disk file, for tests that need [`File`]s.
pub struct DiskTree {
    pub cache: Arc<PageCache>,
    pub device: Arc<Spinlock<Device>>,
    vfs: Vfs,
    ctx: Ctx,
}

/// The root directory, holding the file under every name.
struct OneFile(Arc<Inode>);

struct Holder(Arc<Inode>);

impl InodeOps for Holder {
    fn as_any(&self) -> &dyn core::any::Any {
        self
    }

    fn lookup(&self, _dir: &Inode, _name: &[u8]) -> Result<Arc<Inode>> {
        Ok(self.0.clone())
    }
}

impl FileSystem for OneFile {
    fn root(&self) -> Result<Arc<Inode>> {
        Ok(self.0.clone())
    }
    fn statfs(&self) -> Result<StatFs> {
        Ok(StatFs::default())
    }
    fn sync(&self) -> Result<()> {
        Ok(())
    }
}

impl DiskTree {
    pub fn new() -> Self {
        let disk = Disk::new(64, 64);
        let (inode, device) = disk.file(1, 0);
        let cache = disk.cache.clone();
        let attr = Attr::new(FileKind::Directory, 0o755, 0, 0, 0);
        let holder = alloc::boxed::Box::new(Holder(inode));
        let root = Inode::new((99, 2), attr, holder, cache.clone(), Backing::Disk);
        let fs = Arc::new(OneFile(root));
        let vfs = Vfs::new(cache.clone(), fs, MountFlags::default(), 8).expect("vfs");
        let ctx = vfs.context(Cred::root());
        DiskTree {
            cache,
            device,
            vfs,
            ctx,
        }
    }

    pub fn open(&self, flags: u32) -> Arc<File> {
        let at = self.ctx.path("/file");
        self.vfs.open(&self.ctx, at, flags, 0).expect("open")
    }

    pub fn vfs_sync(&self) -> Result<()> {
        self.vfs.sync()
    }
}
