//! `/sys` on the new VFS traits: a hierarchy of directories and generated
//! attribute files produced at `open()` time.

use crate::sync::spinlock::Spinlock;
use crate::vfs::cache::PageCache;
use crate::vfs::fileops::FileOps;
use crate::vfs::inode::{next_dev, Backing, DirEntry, FileSystem, Inode, InodeOps, FIRST_COOKIE};
use crate::vfs::page::PageCounts;
use crate::vfs::procfs::ProcFileOps;
use crate::vfs::types::{Attr, Errno, FileKind, Result, StatFs};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

const SYS_DIR_MODE: u32 = 0o040_555;
const SYS_FILE_MODE: u32 = 0o100_444;
const SYS_RW_FILE_MODE: u32 = 0o100_644;
const ROOT_INO: u64 = 1;
const SYSFS_MAGIC: u64 = 0x6265_6572;

/// One generated attribute file under `/sys`.
pub trait SysAttr: Send + Sync + 'static {
    fn read(&self) -> Result<Vec<u8>>;
    fn write(&self, _data: &[u8]) -> Result<usize> {
        Err(Errno::EACCES)
    }
    fn writable(&self) -> bool {
        false
    }
}

enum SysNode {
    Dir {
        ino: u64,
        children: BTreeMap<String, SysNode>,
    },
    Attr {
        ino: u64,
        attr: Arc<dyn SysAttr>,
    },
}

impl SysNode {
    fn ino(&self) -> u64 {
        match self {
            SysNode::Dir { ino, .. } | SysNode::Attr { ino, .. } => *ino,
        }
    }

    fn kind(&self) -> FileKind {
        match self {
            SysNode::Dir { .. } => FileKind::Directory,
            SysNode::Attr { .. } => FileKind::Regular,
        }
    }
}

struct SysFsInner {
    root: SysNode,
    next_ino: u64,
}

/// A `/sys` file system instance holding a tree of generated attributes.
pub struct SysFs {
    dev: u64,
    cache: Arc<PageCache>,
    root: Arc<Inode>,
    inner: Arc<Spinlock<SysFsInner>>,
}

impl SysFs {
    pub fn new(cache: Arc<PageCache>) -> Arc<Self> {
        let dev = next_dev();
        let inner = Arc::new(Spinlock::new(SysFsInner {
            root: SysNode::Dir {
                ino: ROOT_INO,
                children: BTreeMap::new(),
            },
            next_ino: ROOT_INO + 1,
        }));
        let root_ops = Box::new(SysDirOps {
            dev,
            cache: cache.clone(),
            inner: inner.clone(),
            path: Vec::new(),
        });
        let root_attr = Attr::new(FileKind::Directory, SYS_DIR_MODE, 0, 0, 0);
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
        Arc::new(SysFs {
            dev,
            cache,
            root,
            inner,
        })
    }

    /// Register an attribute at a relative slash-separated path such as
    /// `"cpu/core0/freq"`. Intermediate directories are created automatically.
    pub fn register(&self, path: &str, attr: Arc<dyn SysAttr>) -> Result<u64> {
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            return Err(Errno::EINVAL);
        }
        let mut inner = self.inner.lock();
        let mut next_ino = inner.next_ino;
        let ino = insert_attr(&mut inner.root, &parts, attr, &mut next_ino)?;
        inner.next_ino = next_ino;
        Ok(ino)
    }
}

fn insert_attr(
    node: &mut SysNode,
    parts: &[&str],
    attr: Arc<dyn SysAttr>,
    next_ino: &mut u64,
) -> Result<u64> {
    let children = match node {
        SysNode::Dir { children, .. } => children,
        SysNode::Attr { .. } => return Err(Errno::ENOTDIR),
    };
    let (head, rest) = parts.split_first().ok_or(Errno::EINVAL)?;
    if rest.is_empty() {
        if children.contains_key(*head) {
            return Err(Errno::EEXIST);
        }
        let ino = *next_ino;
        *next_ino += 1;
        children.insert(String::from(*head), SysNode::Attr { ino, attr });
        return Ok(ino);
    }
    let child = children.entry(String::from(*head)).or_insert_with(|| {
        let ino = *next_ino;
        *next_ino += 1;
        SysNode::Dir {
            ino,
            children: BTreeMap::new(),
        }
    });
    insert_attr(child, rest, attr, next_ino)
}

fn find_node<'a>(root: &'a SysNode, path: &[String]) -> Option<&'a SysNode> {
    let mut cur = root;
    for part in path {
        match cur {
            SysNode::Dir { children, .. } => cur = children.get(part.as_str())?,
            SysNode::Attr { .. } => return None,
        }
    }
    Some(cur)
}

impl FileSystem for SysFs {
    fn root(&self) -> Result<Arc<Inode>> {
        Ok(self.root.clone())
    }

    fn statfs(&self) -> Result<StatFs> {
        Ok(StatFs {
            magic: SYSFS_MAGIC,
            bsize: 4096,
            blocks: 0,
            bfree: 0,
            bavail: 0,
            files: 0,
            ffree: 0,
            namelen: 255,
        })
    }

    fn sync(&self) -> Result<()> {
        Ok(())
    }
}

struct SysDirOps {
    dev: u64,
    cache: Arc<PageCache>,
    inner: Arc<Spinlock<SysFsInner>>,
    path: Vec<String>,
}

impl InodeOps for SysDirOps {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn lookup(&self, _dir: &Inode, name: &[u8]) -> Result<Arc<Inode>> {
        let name = core::str::from_utf8(name).map_err(|_| Errno::ENOENT)?;
        let (ino, attr_opt) = {
            let inner = self.inner.lock();
            let node = find_node(&inner.root, &self.path).ok_or(Errno::ENOENT)?;
            let children = match node {
                SysNode::Dir { children, .. } => children,
                SysNode::Attr { .. } => return Err(Errno::ENOTDIR),
            };
            let child = children.get(name).ok_or(Errno::ENOENT)?;
            match child {
                SysNode::Dir { ino, .. } => (*ino, None),
                SysNode::Attr { ino, attr } => (*ino, Some(attr.clone())),
            }
        };
        if let Some(attr) = attr_opt {
            let mode = if attr.writable() {
                SYS_RW_FILE_MODE
            } else {
                SYS_FILE_MODE
            };
            let ops = Box::new(SysAttrInodeOps { attr });
            let meta = Attr::new(FileKind::Regular, mode, 0, 0, 0);
            Ok(Inode::new(
                (self.dev, ino),
                meta,
                ops,
                self.cache.clone(),
                Backing::Memory {
                    counts: Arc::new(PageCounts::default()),
                    max_pages: 0,
                },
            ))
        } else {
            let mut next_path = self.path.clone();
            next_path.push(String::from(name));
            let ops = Box::new(SysDirOps {
                dev: self.dev,
                cache: self.cache.clone(),
                inner: self.inner.clone(),
                path: next_path,
            });
            let meta = Attr::new(FileKind::Directory, SYS_DIR_MODE, 0, 0, 0);
            Ok(Inode::new(
                (self.dev, ino),
                meta,
                ops,
                self.cache.clone(),
                Backing::Memory {
                    counts: Arc::new(PageCounts::default()),
                    max_pages: 0,
                },
            ))
        }
    }

    fn readdir(
        &self,
        _dir: &Inode,
        cookie: u64,
        emit: &mut dyn FnMut(DirEntry<'_>) -> bool,
    ) -> Result<()> {
        let snapshot: Vec<(String, u64, FileKind, u64)> = {
            let inner = self.inner.lock();
            let node = find_node(&inner.root, &self.path).ok_or(Errno::ENOENT)?;
            let children = match node {
                SysNode::Dir { children, .. } => children,
                SysNode::Attr { .. } => return Err(Errno::ENOTDIR),
            };
            children
                .iter()
                .filter_map(|(name, child)| {
                    let c = FIRST_COOKIE + child.ino();
                    (c > cookie).then(|| (name.clone(), child.ino(), child.kind(), c))
                })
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

struct SysAttrInodeOps {
    attr: Arc<dyn SysAttr>,
}

impl InodeOps for SysAttrInodeOps {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn open(&self, _inode: &Inode) -> Result<Option<Box<dyn FileOps>>> {
        let data = self.attr.read()?;
        if self.attr.writable() {
            Ok(Some(Box::new(SysRwFileOps {
                inner: ProcFileOps::new(data),
                attr: self.attr.clone(),
            })))
        } else {
            Ok(Some(Box::new(ProcFileOps::new(data))))
        }
    }
}

struct SysRwFileOps {
    inner: ProcFileOps,
    attr: Arc<dyn SysAttr>,
}

impl FileOps for SysRwFileOps {
    fn read(&self, buf: &mut [u8], nonblock: bool) -> Result<usize> {
        self.inner.read(buf, nonblock)
    }

    fn write(&self, buf: &[u8], _nonblock: bool) -> Result<usize> {
        self.attr.write(buf)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        self.inner.read_at(offset, buf)
    }

    fn write_at(&self, _offset: u64, buf: &[u8]) -> Result<usize> {
        self.attr.write(buf)
    }

    fn seek(&self, offset: i64, whence: crate::vfs::file::Whence) -> Result<u64> {
        self.inner.seek(offset, whence)
    }

    fn stat(&self, base: crate::vfs::types::Stat) -> Result<crate::vfs::types::Stat> {
        self.inner.stat(base)
    }
}
