//! ext2 behaviour through the file layer, checked by `e2fsck` and `debugfs`.

use super::disk::TestClock;
use super::ext2_disk::{debugfs, e2fsck, mke2fs, Image, TestDisk};
use crate::fs::block_dev::BlockDevice;
use crate::vfs::cache::PageCache;
use crate::vfs::cred::Cred;
use crate::vfs::ext2::store::Store;
use crate::vfs::ext2::Ext2Fs;
use crate::vfs::file::File;
use crate::vfs::mount::MountFlags;
use crate::vfs::open::flags::*;
use crate::vfs::page::HeapFrames;
use crate::vfs::path::Ctx;
use crate::vfs::types::{FileKind, Result, StatFs};
use crate::vfs::Vfs;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// A mounted volume on a test disk.
pub struct Volume {
    pub vfs: Vfs,
    pub disk: Arc<TestDisk>,
    pub root: Ctx,
}

impl Volume {
    pub fn mount(image: Image) -> Volume {
        Volume::on(TestDisk::new(image)).expect("mount")
    }

    pub fn on(disk: Arc<TestDisk>) -> Result<Volume> {
        let clock = Arc::new(TestClock::default());
        clock.0.store(
            1_700_000_000_000_000_000,
            core::sync::atomic::Ordering::Relaxed,
        );
        let frames = Box::new(HeapFrames::new(1 << 14));
        let cache = PageCache::with_limit(frames, clock, 1 << 24);
        let fs = Ext2Fs::mount(disk.clone(), 0, cache.clone())?;
        let vfs = Vfs::new(cache, fs, MountFlags::default(), 64)?;
        let mut root = vfs.context(Cred::root());
        root.umask = 0;
        Ok(Volume { vfs, disk, root })
    }

    pub fn open(&self, path: &str, flags: u32) -> Result<Arc<File>> {
        self.vfs
            .open(&self.root, self.root.path(path), flags, 0o644)
    }

    pub fn put(&self, path: &str, data: &[u8]) -> Result<()> {
        let file = self.open(path, O_WRONLY | O_CREAT | O_TRUNC)?;
        assert_eq!(file.write(data)?, data.len());
        Ok(())
    }

    pub fn get(&self, path: &str) -> Result<Vec<u8>> {
        Ok(super::fs::rest(&*self.open(path, O_RDONLY)?))
    }

    pub fn mkdir(&self, path: &str) -> Result<()> {
        self.vfs.mkdir(&self.root, self.root.path(path), 0o755)
    }

    pub fn unlink(&self, path: &str) -> Result<()> {
        self.vfs.unlink(&self.root, self.root.path(path))
    }

    pub fn rmdir(&self, path: &str) -> Result<()> {
        self.vfs.rmdir(&self.root, self.root.path(path))
    }

    pub fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.vfs.rename(
            &self.root,
            self.root.path(from),
            self.root.path(to),
            Default::default(),
        )
    }

    pub fn names(&self, path: &str) -> Result<Vec<(Vec<u8>, FileKind)>> {
        let dir = self.open(path, O_RDONLY)?;
        let mut names = Vec::new();
        dir.readdir(|entry| {
            if entry.name != b"." && entry.name != b".." {
                names.push((entry.name.to_vec(), entry.kind));
            }
            true
        })?;
        Ok(names)
    }

    pub fn statfs(&self) -> StatFs {
        self.vfs
            .statfs(&self.root, self.root.path("/"))
            .expect("statfs")
    }

    /// Sync, check the image with `e2fsck`, and mount it again.
    pub fn remount(self) -> Volume {
        let image = self.unmount();
        Volume::mount(image)
    }

    pub fn unmount(self) -> Image {
        self.unmount_image()
    }

    /// The image as a sync leaves it, checked; the volume stays mounted.
    pub fn unmount_image(&self) -> Image {
        self.vfs.sync().expect("sync");
        let image = self.disk.image();
        let (code, report) = e2fsck(&image);
        assert_eq!(code, 0, "e2fsck:\n{report}");
        image
    }
}

pub fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| seed.wrapping_add((i / 251) as u8).wrapping_add(i as u8))
        .collect()
}

fn small(block: &str) -> Image {
    mke2fs(8192, &["-b", block])
}

#[test]
fn files_of_every_shape_survive_a_remount_at_each_block_size() {
    for block in ["1024", "2048", "4096"] {
        let v = Volume::mount(small(block));
        let sizes = [0, 1, 1023, 4096, 12 * 4096 + 1, 700_000];
        for (i, &len) in sizes.iter().enumerate() {
            v.put(&format!("/f{i}"), &pattern(len, i as u8))
                .expect("put");
        }
        v.mkdir("/d").expect("mkdir");
        v.put("/d/inner", b"inner").expect("put");
        let v = v.remount();
        for (i, &len) in sizes.iter().enumerate() {
            let read = v.get(&format!("/f{i}")).expect("get");
            assert!(read == pattern(len, i as u8), "{block} f{i}");
        }
        let dumped = debugfs(&v.unmount(), "cat /f5");
        assert!(dumped == pattern(700_000, 5), "debugfs reads {block}");
    }
}

#[test]
fn reads_what_mke2fs_wrote_and_changes_it() {
    let source = std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/target"))
        .join(format!("ext2-src-{}", std::process::id()));
    std::fs::create_dir_all(source.join("sub")).expect("source tree");
    std::fs::write(source.join("sub/big"), pattern(400_000, 9)).expect("write");
    let link = source.join("fast");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink("sub/big", &link).expect("symlink");
    let dir = source.to_str().expect("utf-8 path");
    let v = Volume::mount(mke2fs(4096, &["-b", "1024", "-d", dir]));
    assert!(v.get("/fast").expect("through the link") == pattern(400_000, 9));
    let names = v.names("/sub").expect("list");
    assert_eq!(names, [(b"big".to_vec(), FileKind::Regular)]);
    v.put("/sub/big", b"new").expect("overwrite");
    v.put("/sub/other", b"other").expect("create");
    let v = v.remount();
    assert_eq!(v.get("/sub/big").expect("get"), b"new");
}

#[test]
fn links_symlinks_and_device_nodes_keep_their_meaning() {
    let v = Volume::mount(small("1024"));
    let ctx = &v.root;
    v.put("/a", b"shared").expect("put");
    v.vfs
        .link(ctx, ctx.path("/a"), ctx.path("/b"), false)
        .expect("link");
    let long = "x/".repeat(100);
    v.vfs
        .symlink(ctx, b"a", ctx.path("/short"))
        .expect("symlink");
    v.vfs
        .symlink(ctx, long.as_bytes(), ctx.path("/long"))
        .expect("symlink");
    v.vfs
        .mknod(ctx, ctx.path("/null"), FileKind::CharDevice, 0o666, 0x103)
        .expect("mknod");
    let v = v.remount();
    let stat = |p: &str| v.vfs.stat(&v.root, v.root.path(p), false).expect("stat");
    assert_eq!((stat("/a").nlink, stat("/a").ino), (2, stat("/b").ino));
    assert_eq!(stat("/null").rdev, 0x103);
    let read = |p: &str| v.vfs.readlink(&v.root, v.root.path(p)).expect("readlink");
    assert_eq!(
        (read("/short"), read("/long")),
        (b"a".to_vec(), long.into_bytes())
    );
    v.unlink("/a").expect("unlink");
    assert_eq!(v.get("/b").expect("get"), b"shared");
    for p in ["/b", "/short", "/long", "/null"] {
        v.unlink(p).expect("unlink");
    }
    v.unmount();
}

#[test]
fn rename_moves_replaces_and_keeps_directory_counts() {
    let v = Volume::mount(small("1024"));
    for dir in ["/a", "/b", "/a/moving", "/b/empty", "/b/full"] {
        v.mkdir(dir).expect("mkdir");
    }
    v.put("/a/moving/f", b"inside").expect("put");
    v.put("/b/full/g", b"g").expect("put");
    v.put("/a/x", b"new").expect("put");
    v.put("/b/x", b"old").expect("put");
    v.rename("/a/x", "/b/x").expect("replace a file");
    assert_eq!(
        v.rename("/a/moving", "/b/full"),
        Err(crate::vfs::types::Errno::ENOTEMPTY)
    );
    v.rename("/a/moving", "/b/empty")
        .expect("replace a directory");
    let v = v.remount();
    assert_eq!(v.get("/b/x").expect("get"), b"new");
    assert_eq!(v.get("/b/empty/f").expect("get"), b"inside");
    assert_eq!(v.get("/b/empty/../x").expect("dotdot"), b"new");
    v.rename("/b/empty", "/b/renamed").expect("same parent");
    v.rename("/b/renamed", "/a/back").expect("back");
    v.unmount();
}

#[test]
fn everything_is_returned_after_removal() {
    let v = Volume::mount(small("1024"));
    let before = v.statfs();
    let dir = |i: usize| format!("/dir{i}");
    for i in 0..5 {
        v.mkdir(&dir(i)).expect("mkdir");
        v.put(&format!("{}/f", dir(i)), &pattern(300_000, 1))
            .expect("put");
    }
    let open = v.open("/dir0/f", O_RDONLY).expect("open");
    v.unlink("/dir0/f").expect("unlink");
    assert!(
        super::fs::rest(&open) == pattern(300_000, 1),
        "still readable"
    );
    drop(open);
    for i in 0..5 {
        if i > 0 {
            v.unlink(&format!("{}/f", dir(i))).expect("unlink");
        }
        v.rmdir(&dir(i)).expect("rmdir");
    }
    v.vfs.sync().expect("sync");
    let after = v.statfs();
    assert_eq!((after.bfree, after.ffree), (before.bfree, before.ffree));
    v.unmount();
}

#[test]
fn truncate_frees_blocks_and_never_shows_old_bytes() {
    let v = Volume::mount(small("1024"));
    v.put("/f", &pattern(600_000, 3)).expect("put");
    v.vfs.sync().expect("sync");
    let full = v.statfs().bfree;
    let file = v.open("/f", O_RDWR).expect("open");
    file.truncate(5000).expect("shrink");
    assert!(v.statfs().bfree > full + 500);
    file.truncate(20_000).expect("grow");
    drop(file);
    let v = v.remount();
    let data = v.get("/f").expect("get");
    assert!(data[..5000] == pattern(600_000, 3)[..5000]);
    assert!(data.len() == 20_000 && data[5000..].iter().all(|&b| b == 0));
}

#[test]
fn a_full_volume_gives_the_short_count_and_stays_clean() {
    let v = Volume::mount(mke2fs(512, &["-b", "1024"]));
    let file = v.open("/f", O_WRONLY | O_CREAT).expect("open");
    let data = pattern(1 << 20, 4);
    let written = file.write(&data).expect("short write");
    assert!(written > 300_000 && written < 512 << 10, "{written}");
    assert_eq!(file.write(&data), Err(crate::vfs::types::Errno::ENOSPC));
    drop(file);
    let v = v.remount();
    assert!(v.get("/f").expect("get") == data[..written]);
}

#[test]
fn two_volumes_are_independent() {
    let a = Volume::mount(small("1024"));
    let b = Volume::mount(small("4096"));
    a.put("/f", b"one").expect("put");
    b.put("/f", b"two").expect("put");
    assert_eq!(a.remount().get("/f").expect("get"), b"one");
    assert_eq!(b.remount().get("/f").expect("get"), b"two");
}

#[test]
fn many_groups_are_used_and_counted() {
    let v = Volume::mount(mke2fs(32 << 10, &["-b", "1024", "-g", "512"]));
    for i in 0..40 {
        v.put(&format!("/f{i}"), &pattern(400_000, i)).expect("put");
    }
    let v = v.remount();
    assert!(v.get("/f39").expect("get") == pattern(400_000, 39));
    v.unmount();
}

#[test]
fn a_three_gib_sparse_file_uses_triple_indirect_blocks() {
    const END: u64 = 3 << 30;
    let v = Volume::mount(small("1024"));
    let file = v.open("/sparse", O_RDWR | O_CREAT).expect("open");
    let marks = [0, 12 << 10, 200 << 20, 1 << 31, END - 5];
    for &at in &marks {
        assert_eq!(file.pwrite(at, b"MARK!"), Ok(5));
    }
    drop(file);
    let v = v.remount();
    let file = v.open("/sparse", O_RDONLY).expect("open");
    let stat = file.stat().expect("stat");
    assert_eq!(stat.size, END);
    assert!(stat.blocks < 200, "{}", stat.blocks);
    let mut buf = [0; 5];
    for &at in &marks {
        assert_eq!(file.pread(at, &mut buf), Ok(5));
        assert_eq!(&buf, b"MARK!", "at {at}");
    }
    assert_eq!(file.pread(1 << 30, &mut buf), Ok(5));
    assert_eq!(buf, [0; 5]);
}

#[test]
fn a_200_mib_file_written_in_64_kib_pieces_reads_back() {
    const PIECE: usize = 64 << 10;
    const PIECES: usize = 200 * 16;
    let v = Volume::mount(mke2fs(230 << 10, &["-b", "4096"]));
    let file = v.open("/big", O_WRONLY | O_CREAT).expect("open");
    for i in 0..PIECES {
        assert_eq!(file.write(&pattern(PIECE, i as u8)), Ok(PIECE));
    }
    drop(file);
    let v = v.remount();
    let file = v.open("/big", O_RDONLY).expect("open");
    let mut buf = alloc::vec![0; PIECE];
    for i in 0..PIECES {
        assert_eq!(file.read(&mut buf), Ok(PIECE));
        assert!(buf == pattern(PIECE, i as u8), "piece {i}");
    }
}

#[test]
fn twenty_thousand_files_fit_in_one_directory() {
    const FILES: usize = 20_000;
    let v = Volume::mount(mke2fs(64 << 10, &["-b", "4096", "-N", "21000"]));
    v.mkdir("/d").expect("mkdir");
    for i in 0..FILES {
        v.open(&format!("/d/file number {i}"), O_WRONLY | O_CREAT)
            .expect("create");
    }
    let v = v.remount();
    let names: BTreeMap<_, _> = v.names("/d").expect("list").into_iter().collect();
    assert_eq!(names.len(), FILES);
    for i in (0..FILES).step_by(2) {
        v.unlink(&format!("/d/file number {i}")).expect("unlink");
    }
    v.put("/d/reuses the space", b"x").expect("put");
    let v = v.remount();
    assert_eq!(v.names("/d").expect("list").len(), FILES / 2 + 1);
}

#[test]
fn the_metadata_cache_stays_bounded_while_only_reading() {
    let disk = TestDisk::new(mke2fs(4096, &["-b", "1024"]));
    let mut store = Store::new(disk, 0, 1024);
    for block in 0..4000 {
        store.block(block).expect("read");
    }
    assert!(store.cached() <= 512, "{}", store.cached());
}

#[test]
fn a_sync_leaves_the_volume_dirty_while_a_removed_file_is_open() {
    const STATE: usize = 58;
    let v = Volume::mount(small("1024"));
    let state = |v: &Volume| {
        let mut sector = [0; 512];
        v.disk.read_block(2, &mut sector).expect("superblock");
        sector[STATE]
    };
    v.put("/f", b"data").expect("put");
    v.vfs.sync().expect("sync");
    assert_eq!(state(&v) & 1, 1, "clean");
    let open = v.open("/f", O_RDONLY).expect("open");
    v.unlink("/f").expect("unlink");
    v.vfs.sync().expect("sync");
    assert_eq!(state(&v) & 1, 0, "an orphan is allocated");
    drop(open);
    v.vfs.sync().expect("sync");
    assert_eq!(state(&v) & 1, 1, "clean again");
    v.unmount();
}
