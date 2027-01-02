//! Host unit tests for `devfs`, `procfs`, and `sysfs` on the new VFS traits.

use crate::vfs::cache::PageCache;
use crate::vfs::cred::Cred;
use crate::vfs::devfs::{DevFs, DevNode};
use crate::vfs::fileops::FileOps;
use crate::vfs::inode::{FileSystem, FIRST_COOKIE};
use crate::vfs::mount::MountFlags;
use crate::vfs::page::HeapFrames;
use crate::vfs::procfs::{ProcEntry, ProcFs, ProcProvider};
use crate::vfs::sysfs::{SysAttr, SysFs};
use crate::vfs::tmpfs::{Limits, TmpFs};
use crate::vfs::types::{Clock, Errno, FileKind, Result};
use crate::vfs::Vfs;
use crate::vfs::DEFAULT_DENTRY_LIMIT;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

const TEST_CACHE_BYTES: usize = 64 * 4096;

struct ZeroClock;

impl Clock for ZeroClock {
    fn now_ns(&self) -> u64 {
        0
    }
}

fn make_vfs() -> (Vfs, Arc<PageCache>) {
    let cache = PageCache::new(
        Box::new(HeapFrames::new(TEST_CACHE_BYTES / 4096)),
        Arc::new(ZeroClock),
    );
    let root = TmpFs::new(
        cache.clone(),
        Limits {
            pages: 64,
            inodes: 64,
        },
        0o755,
    );
    let vfs = Vfs::new(
        cache.clone(),
        root,
        MountFlags::default(),
        DEFAULT_DENTRY_LIMIT,
    )
    .expect("new vfs");
    (vfs, cache)
}

struct CounterProc {
    reads: AtomicU64,
}

impl ProcProvider for CounterProc {
    fn list(&self) -> Vec<ProcEntry> {
        vec![ProcEntry {
            name: String::from("counter"),
            ino: 2,
            kind: FileKind::Regular,
        }]
    }

    fn generate(&self, _ino: u64, name: &str) -> Result<Vec<u8>> {
        if name != "counter" {
            return Err(Errno::ENOENT);
        }
        let n = self.reads.fetch_add(1, Ordering::Relaxed) + 1;
        Ok(format!("{n}\n").into_bytes())
    }
}

struct TestDevOps;

impl FileOps for TestDevOps {
    fn read(&self, buf: &mut [u8], _nonblock: bool) -> Result<usize> {
        let data = b"dev-ok";
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }
}

struct TestDev;

impl DevNode for TestDev {
    fn open(&self) -> Result<Box<dyn FileOps>> {
        Ok(Box::new(TestDevOps))
    }
}

struct RwSysAttr {
    value: Arc<AtomicU64>,
}

impl SysAttr for RwSysAttr {
    fn read(&self) -> Result<Vec<u8>> {
        let v = self.value.load(Ordering::Relaxed);
        Ok(format!("{v}\n").into_bytes())
    }

    fn write(&self, data: &[u8]) -> Result<usize> {
        let s = core::str::from_utf8(data).map_err(|_| Errno::EINVAL)?;
        let parsed: u64 = s.trim().parse().map_err(|_| Errno::EINVAL)?;
        self.value.store(parsed, Ordering::Relaxed);
        Ok(data.len())
    }

    fn writable(&self) -> bool {
        true
    }
}

#[test]
fn devfs_null_zero_and_custom_device() {
    let (_vfs, cache) = make_vfs();
    let devfs = DevFs::new(cache);
    assert_eq!(devfs.device_count(), 2);

    let root = devfs.root().expect("devfs root");
    let null_ino = root.ops.lookup(&root, b"null").expect("null lookup");
    let null_file = null_ino
        .ops
        .open(&null_ino)
        .expect("open null")
        .expect("null fileops");
    let mut buf = [7u8; 8];
    assert_eq!(null_file.read(&mut buf, false).expect("read null"), 0);
    assert_eq!(null_file.write(b"abc", false).expect("write null"), 3);

    let zero_ino = root.ops.lookup(&root, b"zero").expect("zero lookup");
    let zero_file = zero_ino
        .ops
        .open(&zero_ino)
        .expect("open zero")
        .expect("zero fileops");
    assert_eq!(zero_file.read(&mut buf, false).expect("read zero"), 8);
    assert!(buf.iter().all(|&b| b == 0));

    devfs
        .register("test0", Arc::new(TestDev))
        .expect("register");
    let custom = root.ops.lookup(&root, b"test0").expect("test0 lookup");
    let custom_file = custom
        .ops
        .open(&custom)
        .expect("open test0")
        .expect("test0 fileops");
    let n = custom_file.read(&mut buf, false).expect("read test0");
    assert_eq!(&buf[..n], b"dev-ok");

    devfs.unregister("test0").expect("unregister");
    assert_eq!(devfs.device_count(), 2);
}

#[test]
fn procfs_generates_on_open_and_does_not_revalidate() {
    let (vfs, cache) = make_vfs();
    let provider = Arc::new(CounterProc {
        reads: AtomicU64::new(0),
    });
    let procfs = ProcFs::new(cache, provider);
    let ctx = vfs.context(Cred::root());
    let root = procfs.root().expect("procfs root");

    let dentry = crate::vfs::dentry::Dentry::root(root.clone());
    assert!(!procfs.revalidate(&dentry));
    let _ = ctx;

    let mut names = Vec::new();
    root.ops
        .readdir(&root, FIRST_COOKIE, &mut |entry| {
            names.push(entry.name.to_vec());
            true
        })
        .expect("readdir");
    assert_eq!(names, vec![b"counter".to_vec()]);

    let ino = root.ops.lookup(&root, b"counter").expect("lookup counter");
    let f1 = ino.ops.open(&ino).expect("open 1").expect("fileops 1");
    let f2 = ino.ops.open(&ino).expect("open 2").expect("fileops 2");
    let mut b1 = [0u8; 16];
    let mut b2 = [0u8; 16];
    let n1 = f1.read(&mut b1, false).expect("read 1");
    let n2 = f2.read(&mut b2, false).expect("read 2");
    assert_eq!(&b1[..n1], b"1\n");
    assert_eq!(&b2[..n2], b"2\n");
}

#[test]
fn sysfs_nested_dirs_read_and_write() {
    let (_vfs, cache) = make_vfs();
    let sysfs = SysFs::new(cache);
    let val = Arc::new(AtomicU64::new(1500));
    sysfs
        .register("cpu/core0/freq", Arc::new(RwSysAttr { value: val }))
        .expect("register freq");

    let root = sysfs.root().expect("sysfs root");
    let cpu = root.ops.lookup(&root, b"cpu").expect("lookup cpu");
    let core0 = cpu.ops.lookup(&cpu, b"core0").expect("lookup core0");
    let freq = core0.ops.lookup(&core0, b"freq").expect("lookup freq");

    let f = freq.ops.open(&freq).expect("open").expect("fileops");
    let mut buf = [0u8; 16];
    let n = f.read(&mut buf, false).expect("read");
    assert_eq!(&buf[..n], b"1500\n");

    f.write(b"2400\n", false).expect("write");
    let f2 = freq.ops.open(&freq).expect("open 2").expect("fileops 2");
    let n2 = f2.read(&mut buf, false).expect("read 2");
    assert_eq!(&buf[..n2], b"2400\n");
}
