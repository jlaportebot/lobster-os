//! A tree on `tmpfs` for the tests, with the helpers they share.

use super::disk::TestClock;
use crate::vfs::cache::PageCache;
use crate::vfs::cred::Cred;
use crate::vfs::file::File;
use crate::vfs::mount::MountFlags;
use crate::vfs::open::flags::*;
use crate::vfs::page::HeapFrames;
use crate::vfs::path::Ctx;
use crate::vfs::tmpfs::{Limits, TmpFs};
use crate::vfs::types::{Result, Stat};
use crate::vfs::Vfs;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

pub const ROOMY: Limits = Limits {
    pages: 1024,
    inodes: 1024,
};

pub struct Tree {
    pub vfs: Vfs,
    pub clock: Arc<TestClock>,
    pub root: Ctx,
}

impl Tree {
    pub fn new() -> Tree {
        Tree::limited(ROOMY)
    }

    pub fn limited(limits: Limits) -> Tree {
        let clock = Arc::new(TestClock::default());
        let frames = Box::new(HeapFrames::new(1 << 16));
        let cache = PageCache::with_limit(frames, clock.clone(), 1 << 24);
        let fs = TmpFs::new(cache.clone(), limits, 0o755);
        let vfs = Vfs::new(cache, fs, MountFlags::default(), 64).expect("vfs");
        let mut root = vfs.context(Cred::root());
        root.umask = 0;
        Tree { vfs, clock, root }
    }

    /// Another `tmpfs` for mounting.
    pub fn volume(&self) -> Arc<TmpFs> {
        TmpFs::new(self.vfs.cache.clone(), ROOMY, 0o755)
    }

    pub fn user(&self, uid: u32) -> Ctx {
        let mut ctx = self.vfs.context(Cred::user(uid, uid));
        ctx.umask = 0;
        ctx
    }

    pub fn open(&self, path: &str, flags: u32) -> Result<Arc<File>> {
        self.vfs
            .open(&self.root, self.root.path(path), flags, 0o644)
    }

    pub fn put(&self, path: &str, data: &[u8]) {
        let file = self.open(path, O_WRONLY | O_CREAT | O_TRUNC).expect("put");
        assert_eq!(file.write(data), Ok(data.len()));
    }

    pub fn get(&self, path: &str) -> Result<Vec<u8>> {
        let file = self.open(path, O_RDONLY)?;
        Ok(rest(&file))
    }

    pub fn mkdir(&self, path: &str) {
        self.vfs
            .mkdir(&self.root, self.root.path(path), 0o755)
            .expect("mkdir");
    }

    pub fn stat(&self, path: &str) -> Result<Stat> {
        self.vfs.stat(&self.root, self.root.path(path), false)
    }
}

/// Everything from the file's position to its end.
pub fn rest(file: &File) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let n = file.read(&mut buf).expect("read");
        if n == 0 {
            return data;
        }
        data.extend_from_slice(&buf[..n]);
    }
}
