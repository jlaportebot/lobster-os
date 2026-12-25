//! Points of the design that no other test pins down.

use super::fs::Tree;
use crate::vfs::cache::PageCache;
use crate::vfs::cred::{MAY_EXEC, MAY_READ};
use crate::vfs::file::{File, FileOps};
use crate::vfs::fileops::{AnonKind, Mapped, PollTable, DEFAULT_POLL};
use crate::vfs::mount::MountFlags;
use crate::vfs::open::flags::*;
use crate::vfs::page::{HeapFrames, PAGE_SIZE};
use crate::vfs::types::{Errno, FileKind};
use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::Ordering;

#[test]
fn error_numbers_are_those_of_linux() {
    use Errno::*;
    let table = [
        (EPERM, 1),
        (ENOENT, 2),
        (EINTR, 4),
        (EIO, 5),
        (ENXIO, 6),
        (EBADF, 9),
        (EAGAIN, 11),
        (ENOMEM, 12),
        (EACCES, 13),
        (EFAULT, 14),
        (EBUSY, 16),
        (EEXIST, 17),
        (EXDEV, 18),
        (ENODEV, 19),
        (ENOTDIR, 20),
        (EISDIR, 21),
        (EINVAL, 22),
        (ENFILE, 23),
        (EMFILE, 24),
        (ENOTTY, 25),
        (EFBIG, 27),
        (ENOSPC, 28),
        (ESPIPE, 29),
        (EROFS, 30),
        (EMLINK, 31),
        (EPIPE, 32),
        (ERANGE, 34),
        (ENAMETOOLONG, 36),
        (ENOSYS, 38),
        (ENOTEMPTY, 39),
        (ELOOP, 40),
        (EOVERFLOW, 75),
        (EOPNOTSUPP, 95),
    ];
    for (errno, number) in table {
        assert_eq!(errno.code(), number, "{errno:?}");
    }
}

#[test]
fn stat_fills_every_field_and_the_times_follow_changes() {
    let t = Tree::new();
    let at = |ns| t.clock.0.store(ns, Ordering::Relaxed);
    at(1_000_000_001);
    t.put("/f", b"x");
    let made = t.stat("/f").expect("stat");
    assert_eq!((made.mode, made.nlink), (0o100644, 1));
    assert_eq!((made.uid, made.gid, made.rdev), (0, 0, 0));
    assert_eq!((made.size, made.blocks), (1, 8));
    assert_eq!(made.blksize as usize, PAGE_SIZE);
    assert!(made.dev != 0 && made.ino != 0);
    assert_eq!(
        (made.atime, made.mtime, made.ctime),
        (1_000_000_001, 1_000_000_001, 1_000_000_001)
    );
    at(2_000_000_002);
    t.put("/f", b"yy");
    let written = t.stat("/f").expect("stat");
    assert_eq!(
        (written.mtime, written.ctime),
        (2_000_000_002, 2_000_000_002)
    );
    at(3_000_000_003);
    t.vfs
        .chmod(&t.root, t.root.path("/f"), 0o600)
        .expect("chmod");
    let changed = t.stat("/f").expect("stat");
    assert_eq!(
        (changed.mtime, changed.ctime),
        (2_000_000_002, 3_000_000_003)
    );
    let root = t.stat("/").expect("root").mtime;
    t.put("/g", b"");
    assert!(t.stat("/").expect("root").mtime > root);
}

#[test]
fn device_nodes_keep_their_number() {
    let t = Tree::new();
    let at = t.root.path("/null");
    t.vfs
        .mknod(&t.root, at, FileKind::CharDevice, 0o666, 0x103)
        .expect("mknod");
    let stat = t.stat("/null").expect("stat");
    assert_eq!((stat.mode, stat.rdev), (0o020666, 0x103));
}

#[test]
fn the_default_cache_limit_is_a_quarter_of_free_memory() {
    let clock = Arc::new(super::disk::TestClock::default());
    let cache = PageCache::new(Box::new(HeapFrames::new(400)), clock);
    assert_eq!(cache.limit_pages(), 100);
}

#[test]
fn a_missing_name_is_remembered_until_it_is_made() {
    let t = Tree::new();
    assert_eq!(t.stat("/n").map(drop), Err(Errno::ENOENT));
    let root = t.root.root.dentry.clone();
    let negative = t.vfs.dcache.get(&root, b"n").expect("cached miss");
    assert!(negative.inode().is_none());
    t.put("/n", b"x");
    assert_eq!(t.get("/n").expect("made"), b"x");
}

#[test]
fn several_volumes_mount_side_by_side_and_on_top_of_each_other() {
    let t = Tree::new();
    let mount = |path: &str| {
        let at = t.root.path(path);
        let flags = MountFlags::default();
        t.vfs.mount(&t.root, at, t.volume(), flags).expect("mount");
    };
    for dir in ["/a", "/b"] {
        t.mkdir(dir);
        mount(dir);
    }
    t.put("/a/f", b"a");
    assert_eq!(t.stat("/b/f").map(drop), Err(Errno::ENOENT));
    mount("/a");
    assert_eq!(t.stat("/a/f").map(drop), Err(Errno::ENOENT));
    t.vfs.umount(&t.root, t.root.path("/a")).expect("umount");
    assert_eq!(t.get("/a/f").expect("lower volume"), b"a");
}

#[test]
fn noexec_refuses_execution_and_nosuid_reaches_the_opener() {
    let t = Tree::new();
    t.mkdir("/m");
    let flags = MountFlags {
        no_exec: true,
        no_suid: true,
        ..MountFlags::default()
    };
    t.vfs
        .mount(&t.root, t.root.path("/m"), t.volume(), flags)
        .expect("mount");
    t.put("/m/x", b"");
    let at = t.root.path("/m/x");
    t.vfs.chmod(&t.root, at, 0o755).expect("chmod");
    let may = |mask| t.vfs.access(&t.root, t.root.path("/m/x"), mask);
    assert_eq!(may(MAY_EXEC), Err(Errno::EACCES));
    assert_eq!(may(MAY_READ), Ok(()));
    // Directories are still searched.
    let dir = t.vfs.access(&t.root, t.root.path("/m"), MAY_EXEC);
    assert_eq!(dir, Ok(()));
    let file = t.open("/m/x", O_RDONLY).expect("open");
    assert!(file.location().expect("location").mnt.flags.no_suid);
}

struct Echo;

impl FileOps for Echo {
    fn read(&self, buf: &mut [u8], nonblock: bool) -> crate::vfs::types::Result<usize> {
        if nonblock {
            return Err(Errno::EAGAIN);
        }
        buf.fill(b'e');
        Ok(buf.len())
    }
}

#[test]
fn a_file_without_a_name_goes_to_its_own_operations() {
    let file = File::anonymous(Box::new(Echo), O_RDONLY);
    let mut buf = [0; 2];
    assert_eq!(file.read(&mut buf), Ok(2));
    assert_eq!(&buf, b"ee");
    assert_eq!(file.pread(0, &mut buf), Err(Errno::ESPIPE));
    file.set_status_flags(O_NONBLOCK);
    assert_eq!(file.read(&mut buf), Err(Errno::EAGAIN));
}

struct Kind(AnonKind);

impl FileOps for Kind {
    fn anon_kind(&self) -> AnonKind {
        self.0
    }
}

#[test]
fn a_file_without_an_operation_gives_the_errors_of_linux() {
    let file = File::anonymous(Box::new(Echo), O_RDWR);
    assert_eq!(file.pwrite(0, b"x"), Err(Errno::ESPIPE));
    assert_eq!(file.ioctl(1, 2), Err(Errno::ENOTTY));
    assert_eq!(file.mmap(0, 4096), Err(Errno::ENODEV));
    assert_eq!(file.poll(&mut PollTable::default()), DEFAULT_POLL);
    let t = Tree::new();
    t.put("/f", b"x");
    let plain = t.open("/f", O_RDONLY).expect("open");
    assert_eq!(plain.ioctl(1, 2), Err(Errno::ENOTTY));
    assert_eq!(plain.mmap(0, 1), Ok(Mapped::Pages));
}

#[test]
fn anonymous_files_stat_as_on_linux() {
    let modes = [
        (AnonKind::Pipe, 0o010_600),
        (AnonKind::Socket, 0o140_777),
        (AnonKind::Other, 0o600),
    ];
    for (kind, mode) in modes {
        let file = File::anonymous_for(Box::new(Kind(kind)), O_RDWR, (7, 8, 9));
        let stat = file.stat().expect("stat");
        assert_eq!((stat.mode, stat.nlink, stat.size), (mode, 1, 0));
        assert_eq!((stat.uid, stat.gid, stat.mtime), (7, 8, 9));
        assert!(stat.ino != 0 && stat.dev != 0);
    }
}
