//! Regression tests for the findings of the first review of the file layer.

use super::disk::{Disk, DiskTree};
use super::fs::Tree;
use crate::vfs::attr::SetTime;
use crate::vfs::cache::{DIRTY_EXPIRE_NS, WRITE_BACKOFF_NS};
use crate::vfs::dentry::Dentry;
use crate::vfs::file::Whence;
use crate::vfs::inode::{Dirt, FileSystem, Inode, RenameMode};
use crate::vfs::mount::MountFlags;
use crate::vfs::open::flags::*;
use crate::vfs::page::PAGE_SIZE;
use crate::vfs::tmpfs::TmpFs;
use crate::vfs::types::{Errno, StatFs};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

const PAGE: u64 = PAGE_SIZE as u64;

fn mount(t: &Tree, at: &str) {
    let flags = MountFlags::default();
    t.vfs
        .mount(&t.root, t.root.path(at), t.volume(), flags)
        .expect("mount");
}

fn umount(t: &Tree, at: &str) -> crate::vfs::types::Result<()> {
    t.vfs.umount(&t.root, t.root.path(at))
}

#[test]
fn a_refused_umount_keeps_submounts_and_held_names() {
    let t = Tree::new();
    t.mkdir("/m");
    mount(&t, "/m");
    t.mkdir("/m/sub");
    mount(&t, "/m/sub");
    let dev = t.stat("/m/sub").expect("sub").dev;
    assert_eq!(umount(&t, "/m"), Err(Errno::EBUSY));
    assert_eq!(t.stat("/m/sub").expect("sub").dev, dev);
    assert_eq!(umount(&t, "/m/sub"), Ok(()));
    assert_eq!(umount(&t, "/m"), Ok(()));
}

#[test]
fn a_file_system_mounted_twice_has_one_tree_of_names() {
    let t = Tree::new();
    t.mkdir("/a");
    t.mkdir("/b");
    let volume = t.volume();
    let flags = MountFlags::default();
    for at in ["/a", "/b"] {
        t.vfs
            .mount(&t.root, t.root.path(at), volume.clone(), flags)
            .expect("mount");
    }
    t.put("/a/f", b"x");
    assert!(t.stat("/b/f").is_ok());
    t.vfs.unlink(&t.root, t.root.path("/b/f")).expect("unlink");
    assert_eq!(t.stat("/a/f").map(drop), Err(Errno::ENOENT));
    let held = t.open("/b", O_RDONLY).expect("held");
    assert_eq!(umount(&t, "/a"), Ok(()));
    assert!(t.stat("/b").is_ok());
    drop(held);
    assert_eq!(umount(&t, "/b"), Ok(()));
}

/// A tree that never trusts a remembered name.
struct Volatile(Arc<TmpFs>);

impl FileSystem for Volatile {
    fn root(&self) -> crate::vfs::types::Result<Arc<Inode>> {
        self.0.root()
    }
    fn statfs(&self) -> crate::vfs::types::Result<StatFs> {
        self.0.statfs()
    }
    fn sync(&self) -> crate::vfs::types::Result<()> {
        Ok(())
    }
    fn revalidate(&self, _dentry: &Dentry) -> bool {
        false
    }
}

#[test]
fn a_tree_that_revalidates_keeps_mounts_and_identity() {
    let t = Tree::new();
    t.mkdir("/v");
    let flags = MountFlags::default();
    let fs = Arc::new(Volatile(t.volume()));
    t.vfs
        .mount(&t.root, t.root.path("/v"), fs, flags)
        .expect("mount");
    t.mkdir("/v/a");
    t.mkdir("/v/a/b");
    let under = t.stat("/v/a").expect("a").dev;
    mount(&t, "/v/a");
    assert_ne!(t.stat("/v/a").expect("a").dev, under);
    assert_eq!(t.vfs.rmdir(&t.root, t.root.path("/v/a")), Err(Errno::EBUSY));
    assert_eq!(umount(&t, "/v/a"), Ok(()));
    let into = t.vfs.rename(
        &t.root,
        t.root.path("/v/a"),
        t.root.path("/v/a/b/c"),
        RenameMode::Replace,
    );
    assert_eq!(into, Err(Errno::EINVAL));
}

#[test]
fn removed_directories_are_not_kept_alive_by_names_below_them() {
    let t = Tree::new();
    let free = || {
        t.vfs
            .statfs(&t.root, t.root.path("/"))
            .expect("statfs")
            .ffree
    };
    let before = free();
    for _ in 0..10 {
        t.mkdir("/d");
        assert!(t.stat("/d/missing").is_err());
        t.vfs.rmdir(&t.root, t.root.path("/d")).expect("rmdir");
        t.mkdir("/old");
        t.mkdir("/new");
        assert!(t.stat("/new/missing").is_err());
        t.vfs
            .rename(
                &t.root,
                t.root.path("/old"),
                t.root.path("/new"),
                RenameMode::Replace,
            )
            .expect("replace");
        t.vfs.rmdir(&t.root, t.root.path("/new")).expect("rmdir");
    }
    // The last removed names may linger as negative entries, holding nothing.
    assert_eq!(free(), before);
}

fn file_of_mode(t: &Tree, mode: u32) {
    t.put("/f", b"data");
    t.vfs
        .chmod(&t.root, t.root.path("/f"), mode)
        .expect("chmod");
}

#[test]
fn only_the_owner_sets_a_given_time() {
    let t = Tree::new();
    file_of_mode(&t, 0o666);
    let other = t.user(1000);
    let set = |time| t.vfs.utimes(&other, other.path("/f"), (time, time), true);
    assert_eq!(set(SetTime::To(5)), Err(Errno::EPERM));
    assert_eq!(set(SetTime::Now), Ok(()));
}

#[test]
fn truncate_by_path_needs_write_access() {
    let t = Tree::new();
    file_of_mode(&t, 0o644);
    let other = t.user(1000);
    let cut = t.vfs.truncate(&other, other.path("/f"), 0);
    assert_eq!(cut, Err(Errno::EACCES));
    assert_eq!(t.stat("/f").expect("stat").size, 4);
}

#[test]
fn chown_clears_the_set_id_bits() {
    let t = Tree::new();
    let chown = |owner| t.vfs.chown(&t.root, t.root.path("/f"), owner, true);
    for owner in [(Some(1000), None), (None, Some(1000)), (None, None)] {
        file_of_mode(&t, 0o6755);
        chown(owner).expect("chown");
        assert_eq!(t.stat("/f").expect("stat").mode & 0o7777, 0o755);
    }
}

#[test]
fn a_mount_point_is_not_renamed_or_replaced() {
    let t = Tree::new();
    t.mkdir("/m");
    t.mkdir("/d");
    mount(&t, "/m");
    for (from, to) in [("/m", "/x"), ("/d", "/m")] {
        let (from, to) = (t.root.path(from), t.root.path(to));
        let moved = t.vfs.rename(&t.root, from, to, RenameMode::Replace);
        assert_eq!(moved, Err(Errno::EBUSY));
    }
}

#[test]
fn metadata_changes_reach_flush_inode() {
    let disk = Disk::new(64, 64);
    let (file, device) = disk.file(1, PAGE);
    let flushed = || device.lock().flushed;
    file.truncate(0).expect("truncate");
    disk.cache.sync_dev(99).expect("sync");
    assert_eq!(flushed(), 1);
    disk.cache.sync_dev(99).expect("sync");
    assert_eq!(flushed(), 1);
    file.update_attr(|attr| attr.mode = 0o600);
    assert_eq!(file.dirt(), Some(Dirt::Attr));
    disk.cache.sync_dev(99).expect("sync");
    file.update_attr(|attr| attr.atime = 7);
    assert_eq!(file.dirt(), Some(Dirt::Time));
    disk.clock.0.store(DIRTY_EXPIRE_NS, Ordering::Relaxed);
    disk.cache.writeback_expired();
    assert_eq!((flushed(), file.dirt()), (3, None));
}

#[test]
fn a_removed_inode_is_not_held_back_for_its_metadata() {
    let disk = Disk::new(64, 64);
    let (file, _device) = disk.file(1, 0);
    file.update_attr(|attr| attr.mode = 0o600);
    file.update_attr(|attr| attr.nlink = 0);
    assert_eq!(Arc::strong_count(&file), 1);
}

#[test]
fn pinned_pages_over_the_limit_do_not_flush_every_write() {
    let disk = Disk::new(16, 64);
    let (mapped, _) = disk.file(1, 24 * PAGE);
    let (other, device) = disk.file(2, PAGE);
    let pins: Vec<_> = (0..24).map(|i| mapped.page(i).expect("pin")).collect();
    assert_eq!(disk.cache.listed_pages(), 0);
    for _ in 0..50 {
        other.write_at(0, b"x").expect("write");
    }
    assert_eq!(device.lock().attempts, 0);
    drop(pins);
    assert!(disk.cache.listed_pages() >= 24);
}

#[test]
fn a_failing_device_is_not_retried_on_every_write() {
    let disk = Disk::new(16, 64);
    let (file, device) = disk.file(1, 0);
    device.lock().fail_writes = true;
    for i in 0..50 {
        file.write_at(i % 8 * PAGE, b"x").expect("write");
    }
    assert_eq!(device.lock().attempts, 1);
    device.lock().fail_writes = false;
    disk.clock.0.store(WRITE_BACKOFF_NS, Ordering::Relaxed);
    file.write_at(0, b"x").expect("write");
    assert!(device.lock().attempts > 1);
}

#[test]
fn every_opener_hears_of_a_failed_write_back() {
    let t = DiskTree::new();
    let (a, b) = (t.open(O_RDWR), t.open(O_RDWR));
    t.device.lock().fail_writes = true;
    a.write(b"x").expect("write");
    assert_eq!(a.fsync(), Err(Errno::EIO));
    t.device.lock().fail_writes = false;
    assert_eq!(t.vfs_sync(), Ok(()));
    assert_eq!(b.fsync(), Err(Errno::EIO));
    assert_eq!((a.fsync(), b.fsync()), (Ok(()), Ok(())));
}

#[test]
fn o_sync_writes_through() {
    let t = DiskTree::new();
    for flags in [O_DSYNC, O_SYNC] {
        t.open(O_WRONLY | flags).write(b"now").expect("write");
        assert_eq!(t.cache.dirty_pages(), 0);
    }
    t.device.lock().fail_writes = true;
    let failed = t.open(O_WRONLY | O_SYNC).write(b"no");
    assert_eq!(failed, Err(Errno::EIO));
}

#[test]
fn an_access_past_the_largest_offset_is_invalid() {
    let t = Tree::new();
    t.put("/f", b"");
    let file = t.open("/f", O_RDWR).expect("open");
    let last = i64::MAX as u64;
    assert_eq!(file.pwrite(last - 1, b"ab"), Err(Errno::EINVAL));
    assert_eq!(file.pread(last, &mut [0; 1]), Err(Errno::EINVAL));
    file.seek(i64::MAX, Whence::Set).expect("seek");
    assert_eq!(file.write(b"a"), Err(Errno::EINVAL));
    assert_eq!(file.read(&mut [0; 1]), Err(Errno::EINVAL));
}

#[test]
fn a_refused_truncate_changes_nothing() {
    let disk = Disk::new(64, 64);
    let (file, device) = disk.file(1, 2 * PAGE);
    file.write_at(PAGE, b"kept").expect("write");
    device.lock().fail_truncates = true;
    assert_eq!(file.truncate(1), Err(Errno::EIO));
    assert_eq!((file.size(), disk.cache.dirty_pages()), (2 * PAGE, 1));
}

#[test]
fn link_waits_for_the_source_files_lock() {
    let t = Tree::new();
    t.put("/f", b"x");
    let found = t
        .vfs
        .resolve(&t.root, t.root.path("/f"), false)
        .expect("resolve");
    let held = found.inode().expect("inode").io.lock();
    std::thread::scope(|scope| {
        let link = scope.spawn(|| {
            t.vfs
                .link(&t.root, t.root.path("/f"), t.root.path("/g"), false)
        });
        std::thread::sleep(core::time::Duration::from_millis(100));
        assert!(!link.is_finished());
        drop(held);
        assert_eq!(link.join().expect("thread"), Ok(()));
    });
}

#[test]
fn a_sparse_memory_file_reports_its_holes() {
    let t = Tree::new();
    let file = t.open("/s", O_RDWR | O_CREAT).expect("open");
    file.pwrite(2 * PAGE, b"x").expect("write");
    file.pwrite(5 * PAGE, b"y").expect("write");
    let seek = |at: u64, whence| file.seek(at as i64, whence);
    assert_eq!(seek(0, Whence::Data), Ok(2 * PAGE));
    assert_eq!(seek(0, Whence::Hole), Ok(0));
    assert_eq!(seek(2 * PAGE, Whence::Hole), Ok(3 * PAGE));
    assert_eq!(seek(3 * PAGE, Whence::Data), Ok(5 * PAGE));
    assert_eq!(seek(5 * PAGE, Whence::Hole), Ok(5 * PAGE + 1));
}

#[test]
fn links_inside_links_are_walked_without_recursion() {
    let t = Tree::new();
    t.mkdir("/d");
    t.put("/d/end", b"x");
    // Each target has the previous link in its middle: 40 nested levels.
    let mut below = String::from("/d");
    for i in 0..40 {
        let at = format!("/l{i}");
        let target = format!("{below}/.");
        t.vfs
            .symlink(&t.root, target.as_bytes(), t.root.path(&at))
            .expect("symlink");
        below = at;
    }
    assert!(t.stat("/l39/end").is_ok());
    assert!(t.open("/l39/end", O_RDONLY).is_ok());
}

#[test]
fn what_is_left_to_walk_stays_under_path_max() {
    let t = Tree::new();
    t.mkdir("/d");
    t.put("/d/end", b"x");
    let long = "./".repeat(1500);
    t.vfs
        .symlink(&t.root, format!("{long}d").as_bytes(), t.root.path("/a"))
        .expect("symlink");
    t.vfs
        .symlink(&t.root, format!("{long}a").as_bytes(), t.root.path("/b"))
        .expect("symlink");
    assert!(t.stat("/a/end").is_ok());
    let tail = "./".repeat(700);
    let path = format!("/b/{tail}end");
    assert_eq!(t.stat(&path).map(drop), Err(Errno::ENAMETOOLONG));
}
