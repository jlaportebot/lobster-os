//! `tmpfs`: sparse data, the size and inode limits, stable listing cookies.

use super::fs::{Tree, ROOMY};
use crate::vfs::open::flags::*;
use crate::vfs::page::PAGE_SIZE;
use crate::vfs::tmpfs::Limits;
use crate::vfs::types::Errno;
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

const PAGE: u64 = PAGE_SIZE as u64;

#[test]
fn holes_read_as_zero_and_take_no_space() {
    let t = Tree::new();
    let file = t.open("/f", O_RDWR | O_CREAT).expect("open");
    assert_eq!(file.pwrite(10 * PAGE + 1, b"end"), Ok(3));
    let stat = file.stat().expect("stat");
    assert_eq!((stat.size, stat.blocks), (10 * PAGE + 4, 8));
    let mut buf = vec![0xEE; 2 * PAGE_SIZE];
    assert_eq!(file.pread(PAGE - 1, &mut buf), Ok(2 * PAGE_SIZE));
    assert!(buf.iter().all(|&b| b == 0));
    assert_eq!(file.stat().expect("stat").blocks, 8);
}

#[test]
fn truncate_drops_pages_and_zeroes_the_tail() {
    let t = Tree::new();
    t.put("/f", &vec![7; 3 * PAGE_SIZE]);
    let file = t.open("/f", O_RDWR).expect("open");
    file.truncate(10).expect("shrink");
    assert_eq!(file.stat().expect("stat").blocks, 8);
    file.truncate(PAGE + 1).expect("grow");
    let data = t.get("/f").expect("read");
    assert_eq!(data.len(), PAGE_SIZE + 1);
    assert_eq!(data[..10], [7; 10]);
    assert!(data[10..].iter().all(|&b| b == 0));
    assert_eq!(
        t.vfs.statfs(&t.root, t.root.path("/")).map(|s| s.bfree),
        Ok(1023)
    );
}

#[test]
fn a_full_volume_gives_the_short_count_then_enospc() {
    let t = Tree::limited(Limits { pages: 3, ..ROOMY });
    let file = t.open("/f", O_WRONLY | O_CREAT).expect("open");
    let data = vec![1; 5 * PAGE_SIZE];
    assert_eq!(file.write(&data), Ok(3 * PAGE_SIZE));
    assert_eq!(file.stat().expect("stat").size, 3 * PAGE);
    assert_eq!(file.write(&data), Err(Errno::ENOSPC));
    assert_eq!(file.pwrite(0, b"over"), Ok(4));
    drop(file);
    t.vfs.unlink(&t.root, t.root.path("/f")).expect("unlink");
    t.put("/g", &data[..3 * PAGE_SIZE]);
}

#[test]
fn inodes_are_limited_and_returned() {
    let t = Tree::limited(Limits { inodes: 3, ..ROOMY });
    t.put("/a", b"");
    t.mkdir("/d");
    let third = t.open("/c", O_WRONLY | O_CREAT).map(drop);
    assert_eq!(third, Err(Errno::ENOSPC));
    t.vfs.unlink(&t.root, t.root.path("/a")).expect("unlink");
    t.put("/c", b"");
}

#[test]
fn a_listing_resumes_past_changes() {
    let t = Tree::new();
    for i in 0..6 {
        t.put(&format!("/f{i}"), b"");
    }
    let dir = t.open("/", O_RDONLY).expect("open");
    let mut seen = Vec::new();
    dir.readdir(|entry| {
        let take = seen.len() < 4;
        if take {
            seen.push(entry.name.to_vec());
        }
        take
    })
    .expect("first");
    assert_eq!(seen, [&b"."[..], b"..", b"f0", b"f1"]);
    for gone in ["/f0", "/f2"] {
        t.vfs.unlink(&t.root, t.root.path(gone)).expect("unlink");
    }
    t.put("/g", b"");
    seen.clear();
    dir.readdir(|entry| {
        seen.push(entry.name.to_vec());
        true
    })
    .expect("rest");
    assert_eq!(seen, [&b"f3"[..], b"f4", b"f5", b"g"]);
}

#[test]
fn a_very_deep_tree_is_torn_down_without_recursion() {
    let t = Tree::new();
    let mut ctx = t.user(0);
    for _ in 0..900 {
        t.vfs.mkdir(&ctx, ctx.path("d"), 0o755).expect("mkdir");
        ctx.cwd = t.vfs.resolve(&ctx, ctx.path("d"), true).expect("in");
    }
    drop(ctx);
    drop(t);
}
