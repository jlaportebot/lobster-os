//! Names: walking, the trailing slash and symlink rules, link counts,
//! permissions, and mounts.

use super::fs::Tree;
use crate::vfs::mount::MountFlags;
use crate::vfs::open::flags::*;
use crate::vfs::types::{Errno, FileKind, NAME_MAX, PATH_MAX};
use alloc::format;
use alloc::string::String;

#[test]
fn paths_resolve_through_dots_slashes_and_symlinks() {
    let t = Tree::new();
    t.mkdir("/a");
    t.mkdir("/a/b");
    t.put("/a/b/f", b"x");
    t.vfs
        .symlink(&t.root, b"a/b", t.root.path("/l"))
        .expect("symlink");
    for path in ["a//b/./f", "/a/b/../b/f", "/l/f", "/../a/b/f"] {
        assert_eq!(t.get(path).expect(path), b"x");
    }
    assert_eq!(t.stat("/a/b/f/").map(drop), Err(Errno::ENOTDIR));
    assert_eq!(t.stat("/a/b/f/x").map(drop), Err(Errno::ENOTDIR));
    assert_eq!(t.stat("").map(drop), Err(Errno::ENOENT));
    let link = t.stat("/l").expect("lstat");
    assert_eq!((link.mode & 0o170000, link.size), (0o120000, 3));
    let through = t.stat("/l/").expect("followed");
    assert_eq!(through.mode & 0o170000, 0o040000);
}

#[test]
fn forty_symlinks_are_followed_and_no_more() {
    let t = Tree::new();
    t.put("/f", b"x");
    let mut last = String::from("f");
    for i in 1..=41 {
        let name = format!("l{i}");
        t.vfs
            .symlink(&t.root, last.as_bytes(), t.root.path(&name))
            .expect("symlink");
        last = name;
    }
    assert_eq!(t.get("/l40").expect("40 links"), b"x");
    assert_eq!(t.get("/l41").map(drop), Err(Errno::ELOOP));
}

#[test]
fn long_names_and_paths_are_refused() {
    let t = Tree::new();
    let longest = "n".repeat(NAME_MAX);
    t.put(&longest, b"");
    let over = "n".repeat(NAME_MAX + 1);
    assert_eq!(t.stat(&over).map(drop), Err(Errno::ENAMETOOLONG));
    let path = "./".repeat(PATH_MAX / 2);
    assert_eq!(t.stat(&path).map(drop), Err(Errno::ENAMETOOLONG));
    assert!(t.stat(&path[..PATH_MAX - 2]).is_ok());
}

#[test]
fn hard_links_share_one_inode_and_never_name_a_directory() {
    let t = Tree::new();
    t.put("/a", b"x");
    t.mkdir("/d");
    let link = |old: &str, new: &str| {
        t.vfs
            .link(&t.root, t.root.path(old), t.root.path(new), false)
    };
    assert_eq!(link("/a", "/b"), Ok(()));
    assert_eq!(link("/a", "/b"), Err(Errno::EEXIST));
    assert_eq!(link("/d", "/e"), Err(Errno::EPERM));
    let (a, b) = (t.stat("/a").expect("a"), t.stat("/b").expect("b"));
    assert_eq!((a.ino, a.nlink), (b.ino, 2));
    t.vfs.unlink(&t.root, t.root.path("/a")).expect("unlink");
    assert_eq!(t.stat("/b").expect("b").nlink, 1);
}

#[test]
fn removing_names_checks_the_kind() {
    let t = Tree::new();
    t.mkdir("/d");
    t.put("/d/f", b"");
    let unlink = |p: &str| t.vfs.unlink(&t.root, t.root.path(p));
    let rmdir = |p: &str| t.vfs.rmdir(&t.root, t.root.path(p));
    assert_eq!(unlink("/d"), Err(Errno::EISDIR));
    assert_eq!(rmdir("/d/f"), Err(Errno::ENOTDIR));
    assert_eq!(rmdir("/d"), Err(Errno::ENOTEMPTY));
    assert_eq!(rmdir("/d/."), Err(Errno::EINVAL));
    assert_eq!(rmdir("/d/.."), Err(Errno::ENOTEMPTY));
    assert_eq!(rmdir("/"), Err(Errno::EBUSY));
    assert_eq!(unlink("/d/f/"), Err(Errno::ENOTDIR));
    assert_eq!(unlink("/d/none"), Err(Errno::ENOENT));
}

#[test]
fn umask_and_setgid_directories_shape_new_files() {
    let t = Tree::new();
    let mut ctx = t.user(0);
    ctx.umask = 0o027;
    t.vfs.mkdir(&ctx, ctx.path("/d"), 0o777).expect("mkdir");
    assert_eq!(t.stat("/d").expect("d").mode & 0o7777, 0o750);
    let chown = (None, Some(7));
    t.vfs
        .chown(&t.root, t.root.path("/d"), chown, true)
        .expect("chown");
    t.vfs
        .chmod(&t.root, t.root.path("/d"), 0o2775)
        .expect("chmod");
    t.vfs.mkdir(&ctx, ctx.path("/d/e"), 0o777).expect("mkdir");
    t.vfs
        .mknod(&ctx, ctx.path("/d/f"), FileKind::Fifo, 0o666, 0)
        .expect("mknod");
    let (e, f) = (t.stat("/d/e").expect("e"), t.stat("/d/f").expect("f"));
    assert_eq!((e.gid, e.mode & 0o7777), (7, 0o2750));
    assert_eq!((f.gid, f.mode & 0o7777), (7, 0o640));
}

#[test]
fn every_directory_on_the_way_needs_search_permission() {
    let t = Tree::new();
    t.mkdir("/d");
    t.put("/d/f", b"x");
    t.vfs
        .chmod(&t.root, t.root.path("/d"), 0o700)
        .expect("chmod");
    let user = t.user(5);
    let stat = |p: &str| t.vfs.stat(&user, user.path(p), true).map(drop);
    assert_eq!(stat("/d"), Ok(()));
    assert_eq!(stat("/d/f"), Err(Errno::EACCES));
    assert_eq!(stat("/d/none"), Err(Errno::EACCES));
    let made = t.vfs.mkdir(&user, user.path("/x"), 0o777);
    assert_eq!(made, Err(Errno::EACCES));
}

#[test]
fn a_mount_in_use_is_busy_and_an_unused_one_goes() {
    let t = Tree::new();
    t.mkdir("/m");
    t.put("/m/under", b"u");
    let flags = MountFlags::default();
    t.vfs
        .mount(&t.root, t.root.path("/m"), t.volume(), flags)
        .expect("mount");
    t.put("/m/f", b"x");
    let umount = || t.vfs.umount(&t.root, t.root.path("/m"));
    let open = t.open("/m/f", O_RDONLY).expect("open");
    assert_eq!(umount(), Err(Errno::EBUSY));
    drop(open);
    assert_eq!(umount(), Ok(()));
    assert_eq!(t.get("/m/under").expect("under"), b"u");
    assert_eq!(umount(), Err(Errno::EINVAL));
}

#[test]
fn a_read_only_mount_refuses_every_change() {
    let t = Tree::new();
    t.mkdir("/m");
    let flags = MountFlags {
        read_only: true,
        ..MountFlags::default()
    };
    t.vfs
        .mount(&t.root, t.root.path("/m"), t.volume(), flags)
        .expect("mount");
    let at = t.root.path("/m/d");
    assert_eq!(t.vfs.mkdir(&t.root, at, 0o755), Err(Errno::EROFS));
    let create = t.open("/m/f", O_WRONLY | O_CREAT).map(drop);
    assert_eq!(create, Err(Errno::EROFS));
    let chmod = t.vfs.chmod(&t.root, t.root.path("/m"), 0o700);
    assert_eq!(chmod, Err(Errno::EROFS));
}

#[test]
fn a_full_name_cache_drops_only_unused_names() {
    let t = Tree::new();
    t.put("/kept", b"");
    let held = t.open("/kept", O_RDONLY).expect("open");
    for i in 0..500 {
        t.put(&format!("/f{i}"), b"");
    }
    assert!(t.vfs.dcache.len() <= 64);
    let again = t.open("/kept", O_RDONLY).expect("open");
    let id = |f: &crate::vfs::file::File| f.location().expect("l").dentry.id();
    assert_eq!(id(&held), id(&again));
}
