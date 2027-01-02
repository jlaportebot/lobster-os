//! `/dev` on the new VFS traits: device nodes open directly to their
//! [`FileOps`] implementation rather than going through the page cache.

use crate::sync::spinlock::Spinlock;
use crate::vfs::cache::PageCache;
use crate::vfs::file::Whence;
use crate::vfs::fileops::FileOps;
use crate::vfs::inode::{next_dev, Backing, DirEntry, FileSystem, Inode, InodeOps, FIRST_COOKIE};
use crate::vfs::page::PageCounts;
use crate::vfs::types::{Attr, Errno, FileKind, Result, Stat, StatFs};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicU64, Ordering};

const DEV_DIR_MODE: u32 = 0o040_755;
const DEV_CHAR_MODE: u32 = 0o020_666;
const DEV_BLOCK_MODE: u32 = 0o060_660;
const ROOT_INO: u64 = 1;
const DEVFS_MAGIC: u64 = 0x0102_1994;

/// Factory that produces a [`FileOps`] handle each time a device node is opened.
pub trait DevNode: Send + Sync + 'static {
    fn open(&self) -> Result<Box<dyn FileOps>>;
    fn kind(&self) -> FileKind {
        FileKind::CharDevice
    }
    fn rdev(&self) -> u64 {
        0
    }
    fn mode(&self) -> u32 {
        match self.kind() {
            FileKind::BlockDevice => DEV_BLOCK_MODE,
            _ => DEV_CHAR_MODE,
        }
    }
}

struct RegisteredDev {
    ino: u64,
    cookie: u64,
    node: Arc<dyn DevNode>,
    inode: Arc<Inode>,
}

struct DevFsInner {
    by_name: BTreeMap<String, RegisteredDev>,
    next_ino: u64,
}

/// A `/dev` file system instance holding registered device nodes.
pub struct DevFs {
    dev: u64,
    cache: Arc<PageCache>,
    root: Arc<Inode>,
    inner: Arc<Spinlock<DevFsInner>>,
}

impl DevFs {
    /// Create a new `DevFs` with `/dev/null` and `/dev/zero` pre-registered.
    pub fn new(cache: Arc<PageCache>) -> Arc<Self> {
        let dev = next_dev();
        let inner = Arc::new(Spinlock::new(DevFsInner {
            by_name: BTreeMap::new(),
            next_ino: ROOT_INO + 1,
        }));
        let root_ops = Box::new(DevRootOps {
            inner: inner.clone(),
        });
        let root_attr = Attr::new(FileKind::Directory, DEV_DIR_MODE, 0, 0, 0);
        let root = Inode::new(
            (dev, ROOT_INO),
            root_attr,
            root_ops,
            cache.clone(),
            Backing::Memory {
                counts: Arc::new(PageCounts::default()),
                max_pages: 0,
            },
        );
        let fs = Arc::new(DevFs {
            dev,
            cache,
            root,
            inner,
        });
        let _ = fs.register("null", Arc::new(NullDev));
        let _ = fs.register("zero", Arc::new(ZeroDev));
        fs
    }

    /// Register a device node under `/dev/<name>`.
    pub fn register(&self, name: &str, node: Arc<dyn DevNode>) -> Result<u64> {
        if name.is_empty() || name.contains('/') {
            return Err(Errno::EINVAL);
        }
        let mut inner = self.inner.lock();
        if inner.by_name.contains_key(name) {
            return Err(Errno::EEXIST);
        }
        let ino = inner.next_ino;
        inner.next_ino += 1;
        let cookie = FIRST_COOKIE + ino;
        let kind = node.kind();
        let mut attr = Attr::new(kind, node.mode(), 0, 0, 0);
        attr.rdev = node.rdev();
        let ops = Box::new(DevFileInodeOps { node: node.clone() });
        let inode = Inode::new(
            (self.dev, ino),
            attr,
            ops,
            self.cache.clone(),
            Backing::Memory {
                counts: Arc::new(PageCounts::default()),
                max_pages: 0,
            },
        );
        inner.by_name.insert(
            String::from(name),
            RegisteredDev {
                ino,
                cookie,
                node,
                inode,
            },
        );
        Ok(ino)
    }

    /// Remove a previously registered device node.
    pub fn unregister(&self, name: &str) -> Result<()> {
        let mut inner = self.inner.lock();
        inner.by_name.remove(name).map(|_| ()).ok_or(Errno::ENOENT)
    }

    /// Number of currently registered devices.
    pub fn device_count(&self) -> usize {
        self.inner.lock().by_name.len()
    }
}

impl FileSystem for DevFs {
    fn root(&self) -> Result<Arc<Inode>> {
        Ok(self.root.clone())
    }

    fn statfs(&self) -> Result<StatFs> {
        Ok(StatFs {
            magic: DEVFS_MAGIC,
            bsize: 4096,
            blocks: 0,
            bfree: 0,
            bavail: 0,
            files: self.device_count() as u64,
            ffree: 0,
            namelen: 255,
        })
    }

    fn sync(&self) -> Result<()> {
        Ok(())
    }
}

struct DevRootOps {
    inner: Arc<Spinlock<DevFsInner>>,
}

impl InodeOps for DevRootOps {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn lookup(&self, _dir: &Inode, name: &[u8]) -> Result<Arc<Inode>> {
        let name = core::str::from_utf8(name).map_err(|_| Errno::ENOENT)?;
        let inner = self.inner.lock();
        inner
            .by_name
            .get(name)
            .map(|entry| entry.inode.clone())
            .ok_or(Errno::ENOENT)
    }

    fn readdir(
        &self,
        _dir: &Inode,
        cookie: u64,
        emit: &mut dyn FnMut(DirEntry<'_>) -> bool,
    ) -> Result<()> {
        let snapshot: Vec<(String, u64, FileKind, u64)> = {
            let inner = self.inner.lock();
            inner
                .by_name
                .iter()
                .filter(|(_, entry)| entry.cookie > cookie)
                .map(|(name, entry)| (name.clone(), entry.ino, entry.node.kind(), entry.cookie))
                .collect()
        };
        for (name, ino, kind, c) in snapshot {
            let cont = emit(DirEntry {
                name: name.as_bytes(),
                ino,
                kind,
                cookie: c,
            });
            if !cont {
                break;
            }
        }
        Ok(())
    }
}

struct DevFileInodeOps {
    node: Arc<dyn DevNode>,
}

impl InodeOps for DevFileInodeOps {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn open(&self, _inode: &Inode) -> Result<Option<Box<dyn FileOps>>> {
        self.node.open().map(Some)
    }
}

struct NullDev;

impl DevNode for NullDev {
    fn open(&self) -> Result<Box<dyn FileOps>> {
        Ok(Box::new(NullFileOps))
    }

    fn rdev(&self) -> u64 {
        (1 << 8) | 3
    }
}

struct NullFileOps;

impl FileOps for NullFileOps {
    fn read(&self, _buf: &mut [u8], _nonblock: bool) -> Result<usize> {
        Ok(0)
    }

    fn write(&self, buf: &[u8], _nonblock: bool) -> Result<usize> {
        Ok(buf.len())
    }

    fn read_at(&self, _offset: u64, _buf: &mut [u8]) -> Result<usize> {
        Ok(0)
    }

    fn write_at(&self, _offset: u64, buf: &[u8]) -> Result<usize> {
        Ok(buf.len())
    }

    fn seek(&self, _offset: i64, _whence: Whence) -> Result<u64> {
        Ok(0)
    }

    fn stat(&self, base: Stat) -> Result<Stat> {
        Ok(base)
    }
}

struct ZeroDev;

impl DevNode for ZeroDev {
    fn open(&self) -> Result<Box<dyn FileOps>> {
        Ok(Box::new(ZeroFileOps {
            pos: AtomicU64::new(0),
        }))
    }

    fn rdev(&self) -> u64 {
        (1 << 8) | 5
    }
}

struct ZeroFileOps {
    pos: AtomicU64,
}

impl FileOps for ZeroFileOps {
    fn read(&self, buf: &mut [u8], _nonblock: bool) -> Result<usize> {
        buf.fill(0);
        self.pos.fetch_add(buf.len() as u64, Ordering::Relaxed);
        Ok(buf.len())
    }

    fn write(&self, buf: &[u8], _nonblock: bool) -> Result<usize> {
        Ok(buf.len())
    }

    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize> {
        buf.fill(0);
        Ok(buf.len())
    }

    fn write_at(&self, _offset: u64, buf: &[u8]) -> Result<usize> {
        Ok(buf.len())
    }

    fn seek(&self, _offset: i64, _whence: Whence) -> Result<u64> {
        Ok(0)
    }
}
