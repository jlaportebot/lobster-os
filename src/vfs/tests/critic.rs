//! Regression tests for the findings of the first review of the file layer.

use super::fs::Tree;
use crate::vfs::dentry::Dentry;
use crate::vfs::inode::{FileSystem, Inode, RenameMode};
use crate::vfs::mount::MountFlags;
use crate::vfs::open::flags::*;
use crate::vfs::tmpfs::TmpFs;
use crate::vfs::types::{Errno, StatFs};
use alloc::sync::Arc;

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
