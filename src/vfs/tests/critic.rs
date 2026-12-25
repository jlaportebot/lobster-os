//! Regression tests for the findings of the first review of the file layer.

use super::fs::Tree;
use crate::vfs::mount::MountFlags;
use crate::vfs::open::flags::*;
use crate::vfs::types::Errno;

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
