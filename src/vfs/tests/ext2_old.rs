//! What the tests of the previous ext2 driver checked and the other ext2
//! tests do not.
//!
//! Left out on purpose: `rename` onto an existing name failing (it replaces,
//! as on Linux); the journal test (there is no journal); timestamps staying
//! zero without a clock and the node table limit (neither exists now); and
//! the prefix-map tests (`etc` and friends surviving a reboot, `tmp` in RAM,
//! seeding), which are about boot wiring and move with the switch-over.

use super::ext2_disk::{debugfs, e2fsck, mke2fs, TestDisk, SECTOR};
use super::ext2_fs::{pattern, Volume};
use crate::fs::block_dev::BlockDevice;
use crate::vfs::open::flags::*;
use crate::vfs::types::{Errno, Stat};
use alloc::string::String;
use alloc::vec::Vec;

/// The clock of a test volume, in nanoseconds.
const CLOCK: u64 = 1_700_000_000_000_000_000;

fn volume() -> Volume {
    Volume::mount(mke2fs(8192, &["-b", "1024"]))
}

fn stat(v: &Volume, path: &str) -> Stat {
    v.vfs.stat(&v.root, v.root.path(path), false).expect("stat")
}

#[test]
fn an_untouched_volume_stays_clean() {
    for block in ["1024", "4096"] {
        let v = Volume::mount(mke2fs(4096, &["-b", block]));
        v.unmount();
    }
}

#[test]
fn overwriting_allocates_and_frees_exactly_the_blocks_needed() {
    let v = volume();
    v.put("/f", &pattern(50_000, 1)).expect("put");
    v.vfs.sync().expect("sync");
    let with_50k = (v.statfs().bfree, stat(&v, "/f").blocks);
    // 49 data blocks and one indirect block, in 512-byte sectors.
    assert_eq!(with_50k.1, 100);
    for len in [100, 300_000, 0, 50_000, 50_000] {
        v.put("/f", &pattern(len, 1)).expect("put");
        v.vfs.sync().expect("sync");
        assert!(v.get("/f").expect("get") == pattern(len, 1), "{len}");
        if len == 0 {
            assert_eq!(stat(&v, "/f").blocks, 0);
        }
    }
    assert_eq!((v.statfs().bfree, stat(&v, "/f").blocks), with_50k);
    v.unmount();
}

#[test]
fn directories_count_their_links_and_missing_names_are_reported() {
    let v = volume();
    v.mkdir("/d").expect("mkdir");
    assert_eq!(stat(&v, "/d").nlink, 2);
    v.mkdir("/d/sub").expect("mkdir");
    v.put("/d/sub/f", b"f").expect("put");
    assert_eq!(stat(&v, "/d").nlink, 3);
    assert_eq!(stat(&v, "/d/.").ino, stat(&v, "/d").ino);
    assert_eq!(stat(&v, "/d/sub/..").ino, stat(&v, "/d").ino);
    assert_eq!(v.rmdir("/d"), Err(Errno::ENOTEMPTY));
    assert_eq!(v.get("/nothing"), Err(Errno::ENOENT));
    assert_eq!(v.unlink("/nothing"), Err(Errno::ENOENT));
    let ino = stat(&v, "/d/sub/f").ino;
    v.rename("/d/sub/f", "/d/sub/g").expect("rename");
    assert_eq!(stat(&v, "/d/sub/g").ino, ino);
    v.unmount();
}

#[test]
fn long_names_and_metadata_survive_a_remount() {
    let v = volume();
    let long = alloc::format!("/{}", "n".repeat(200));
    v.put(&long, &pattern(1234, 3)).expect("put");
    let too_long = alloc::format!("/{}", "n".repeat(256));
    assert_eq!(v.put(&too_long, b""), Err(Errno::ENAMETOOLONG));
    let v = v.remount();
    let meta = stat(&v, &long);
    assert_eq!((meta.size, meta.mode, meta.uid), (1234, 0o100_644, 0));
    let second = CLOCK / 1_000_000_000 * 1_000_000_000;
    assert_eq!((meta.mtime, meta.ctime), (second, second));
    let names = v.names("/").expect("list");
    assert!(names.iter().any(|(n, _)| n.len() == 200));
}

#[test]
fn the_unused_half_of_a_large_inode_record_is_kept() {
    let source = std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/target"))
        .join(alloc::format!("ext2-extra-{}", std::process::id()));
    std::fs::create_dir_all(&source).expect("source tree");
    std::fs::write(source.join("f"), b"old").expect("write");
    let dir = source.to_str().expect("utf-8 path");
    let v = Volume::mount(mke2fs(4096, &["-b", "1024", "-I", "256", "-d", dir]));
    let extra = |text: Vec<u8>| {
        let text = String::from_utf8_lossy(&text).into_owned();
        let line = text.lines().find(|l| l.contains("extra inode fields"));
        line.map(String::from)
    };
    let before = extra(debugfs(&v.unmount_image(), "stat /f"));
    assert!(before.is_some());
    v.put("/f", &pattern(5000, 1)).expect("put");
    assert_eq!(extra(debugfs(&v.unmount(), "stat /f")), before);
}

#[test]
fn a_directory_block_with_a_zeroed_tail_is_still_listed() {
    let v = volume();
    v.mkdir("/legacy").expect("mkdir");
    v.put("/legacy/a", b"1").expect("put");
    v.put("/legacy/b", b"2").expect("put");
    let image = v.unmount();
    let listed = String::from_utf8(debugfs(&image, "blocks /legacy")).expect("text");
    let block: u64 = listed.trim().parse().expect("one block");
    // Shorten the last record, `b`, to its own size and zero what follows.
    let disk = TestDisk::new(image);
    let mut sector = [0; SECTOR];
    disk.read_block(block * 2, &mut sector).expect("read");
    let last = 12 + 12 + 12;
    sector[last + 4..last + 6].copy_from_slice(&12u16.to_le_bytes());
    sector[last + 12..].fill(0);
    disk.write_block(block * 2, &sector).expect("write");
    let zeroes = [0; SECTOR];
    disk.write_block(block * 2 + 1, &zeroes).expect("write");
    assert_ne!(e2fsck(&disk.image()).0, 0, "the damage is real");
    let v = Volume::on(disk).expect("mount");
    let names: Vec<_> = v.names("/legacy").expect("list").into_iter().collect();
    assert_eq!(names.len(), 2);
    assert_eq!(v.get("/legacy/b").expect("get"), b"2");
    v.open("/legacy/b", O_RDONLY).expect("open");
}
