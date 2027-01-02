//! `/proc` on the new VFS traits: files are generated at `open()` time
//! through a pluggable [`ProcProvider`], never projected into RAM nodes.

use crate::sync::spinlock::Spinlock;
use crate::vfs::cache::PageCache;
use crate::vfs::dentry::Dentry;
use crate::vfs::file::Whence;
use crate::vfs::fileops::FileOps;
use crate::vfs::inode::{next_dev, Backing, DirEntry, FileSystem, Inode, InodeOps, FIRST_COOKIE};
use crate::vfs::page::PageCounts;
use crate::vfs::types::{Attr, Errno, FileKind, Result, Stat, StatFs};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

const PROC_DIR_MODE: u32 = 0o040_555;
const PROC_FILE_MODE: u32 = 0o100_444;
const ROOT_INO: u64 = 1;
const PROC_SUPER_MAGIC: u64 = 0x9fa0;

/// Metadata for one entry inside `/proc`.
#[derive(Debug, Clone)]
pub struct ProcEntry {
    pub name: String,
    pub ino: u64,
    pub kind: FileKind,
}

/// Supplies live `/proc` entries and generates their content on demand.
pub trait ProcProvider: Send + Sync + 'static {
    fn list(&self) -> Vec<ProcEntry>;
    fn lookup(&self, name: &str) -> Option<ProcEntry> {
        self.list().into_iter().find(|entry| entry.name == name)
    }
    fn generate(&self, ino: u64, name: &str) -> Result<Vec<u8>>;
}

/// A `/proc` file system instance backed by a [`ProcProvider`].
pub struct ProcFs {
    root: Arc<Inode>,
}

impl ProcFs {
    pub fn new(cache: Arc<PageCache>, provider: Arc<dyn ProcProvider>) -> Arc<Self> {
        let dev = next_dev();
        let root_ops = Box::new(ProcRootOps {
            dev,
            cache: cache.clone(),
            provider,
        });
        let root_attr = Attr::new(FileKind::Directory, PROC_DIR_MODE, 0, 0, 0);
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
        Arc::new(ProcFs { root })
    }
}

impl FileSystem for ProcFs {
    fn root(&self) -> Result<Arc<Inode>> {
        Ok(self.root.clone())
    }

    fn statfs(&self) -> Result<StatFs> {
        Ok(StatFs {
            magic: PROC_SUPER_MAGIC,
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

    fn revalidate(&self, _dentry: &Dentry) -> bool {
        false
    }
}

struct ProcRootOps {
    dev: u64,
    cache: Arc<PageCache>,
    provider: Arc<dyn ProcProvider>,
}

impl InodeOps for ProcRootOps {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn lookup(&self, _dir: &Inode, name: &[u8]) -> Result<Arc<Inode>> {
        let name = core::str::from_utf8(name).map_err(|_| Errno::ENOENT)?;
        let entry = self.provider.lookup(name).ok_or(Errno::ENOENT)?;
        let mode = if entry.kind == FileKind::Directory {
            PROC_DIR_MODE
        } else {
            PROC_FILE_MODE
        };
        let attr = Attr::new(entry.kind, mode, 0, 0, 0);
        let ops = Box::new(ProcFileInodeOps {
            name: entry.name,
            ino: entry.ino,
            provider: self.provider.clone(),
        });
        Ok(Inode::new(
            (self.dev, entry.ino),
            attr,
            ops,
            self.cache.clone(),
            Backing::Memory {
                counts: Arc::new(PageCounts::default()),
                max_pages: 0,
            },
        ))
    }

    fn readdir(
        &self,
        _dir: &Inode,
        cookie: u64,
        emit: &mut dyn FnMut(DirEntry<'_>) -> bool,
    ) -> Result<()> {
        let mut entries = self.provider.list();
        entries.sort_by_key(|entry| entry.ino);
        for entry in entries {
            let entry_cookie = FIRST_COOKIE + entry.ino;
            if entry_cookie <= cookie {
                continue;
            }
            let cont = emit(DirEntry {
                name: entry.name.as_bytes(),
                ino: entry.ino,
                kind: entry.kind,
                cookie: entry_cookie,
            });
            if !cont {
                break;
            }
        }
        Ok(())
    }
}

struct ProcFileInodeOps {
    name: String,
    ino: u64,
    provider: Arc<dyn ProcProvider>,
}

impl InodeOps for ProcFileInodeOps {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn open(&self, _inode: &Inode) -> Result<Option<Box<dyn FileOps>>> {
        let data = self.provider.generate(self.ino, &self.name)?;
        Ok(Some(Box::new(ProcFileOps {
            data,
            pos: Spinlock::new(0),
        })))
    }
}

/// An opened virtual file whose snapshot was generated at `open()`.
pub struct ProcFileOps {
    data: Vec<u8>,
    pos: Spinlock<u64>,
}

impl ProcFileOps {
    pub fn new(data: Vec<u8>) -> Self {
        ProcFileOps {
            data,
            pos: Spinlock::new(0),
        }
    }
}

impl FileOps for ProcFileOps {
    fn read(&self, buf: &mut [u8], _nonblock: bool) -> Result<usize> {
        let mut pos = self.pos.lock();
        let n = self.read_at_locked(*pos, buf);
        *pos += n as u64;
        Ok(n)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        Ok(self.read_at_locked(offset, buf))
    }

    fn seek(&self, offset: i64, whence: Whence) -> Result<u64> {
        let len = self.data.len() as i64;
        let mut pos = self.pos.lock();
        let target = match whence {
            Whence::Set => offset,
            Whence::Current => (*pos as i64).saturating_add(offset),
            Whence::End => len.saturating_add(offset),
            Whence::Data | Whence::Hole => return Err(Errno::ENXIO),
        };
        if target < 0 {
            return Err(Errno::EINVAL);
        }
        *pos = target as u64;
        Ok(*pos)
    }

    fn stat(&self, mut base: Stat) -> Result<Stat> {
        base.size = self.data.len() as u64;
        Ok(base)
    }
}

impl ProcFileOps {
    fn read_at_locked(&self, offset: u64, buf: &mut [u8]) -> usize {
        if offset as usize >= self.data.len() {
            return 0;
        }
        let start = offset as usize;
        let avail = self.data.len() - start;
        let n = avail.min(buf.len());
        buf[..n].copy_from_slice(&self.data[start..start + n]);
        n
    }
}

/// Default Linux-compatible `/proc` provider exposing ABI diagnostics and
/// Cortex-A76 system info files.
pub struct LinuxProcProvider {
    core_count: usize,
}

impl LinuxProcProvider {
    /// Create a provider advertising `core_count` Cortex-A76 cores.
    #[must_use]
    pub const fn new(core_count: usize) -> Self {
        Self { core_count }
    }
}

impl ProcProvider for LinuxProcProvider {
    fn list(&self) -> Vec<ProcEntry> {
        alloc::vec![
            ProcEntry {
                name: String::from("version"),
                ino: 2,
                kind: FileKind::Regular,
            },
            ProcEntry {
                name: String::from("cpuinfo"),
                ino: 3,
                kind: FileKind::Regular,
            },
            ProcEntry {
                name: String::from("filesystems"),
                ino: 4,
                kind: FileKind::Regular,
            },
            ProcEntry {
                name: String::from("missing_syscalls"),
                ino: 5,
                kind: FileKind::Regular,
            },
        ]
    }

    fn generate(&self, _ino: u64, name: &str) -> Result<Vec<u8>> {
        let text = match name {
            "version" => crate::abi::procfs::format_version(),
            "cpuinfo" => crate::abi::procfs::format_cpuinfo(self.core_count),
            "filesystems" => String::from(crate::abi::procfs::format_filesystems()),
            "missing_syscalls" => crate::abi::procfs::format_missing(),
            _ => return Err(Errno::ENOENT),
        };
        Ok(text.into_bytes())
    }
}

#[cfg(test)]
mod linux_proc_tests {
    use super::*;

    #[test]
    fn linux_proc_provider_serves_version_cpuinfo_and_missing_syscalls() {
        let p = LinuxProcProvider::new(4);
        assert_eq!(p.list().len(), 4);
        let ver =
            String::from_utf8(p.generate(2, "version").unwrap_or_default()).unwrap_or_default();
        assert!(ver.contains("Linux version 6.12.0-lobster"));
        let cpu =
            String::from_utf8(p.generate(3, "cpuinfo").unwrap_or_default()).unwrap_or_default();
        assert!(cpu.contains("processor\t: 3"));
        assert!(cpu.contains("atomics"));
        assert_eq!(p.generate(99, "nonexistent"), Err(Errno::ENOENT));
    }
}
