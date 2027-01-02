//! `renameat2`: replacing, the flags, and the cases Linux refuses.

use super::fs::Tree;
use crate::vfs::inode::RenameMode::{self, Exchange, NoReplace, Replace};
use crate::vfs::open::flags::*;
use crate::vfs::types::{Errno, Result};

fn rename(t: &Tree, old: &str, new: &str, mode: RenameMode) -> Result<()> {
    t.vfs
        .rename(&t.root, t.root.path(old), t.root.path(new), mode)
}

#[test]
fn a_file_replaces_a_file_whose_open_handle_stays_good() {
    let t = Tree::new();
    t.put("/a", b"new");
    t.put("/b", b"old");
    let old = t.open("/b", O_RDONLY).expect("open");
    assert_eq!(rename(&t, "/a", "/b", Replace), Ok(()));
    assert_eq!(t.get("/b").expect("b"), b"new");
    assert_eq!(t.stat("/a").map(drop), Err(Errno::ENOENT));
    assert_eq!(super::fs::rest(&old), b"old");
    assert_eq!(old.stat().expect("stat").nlink, 0);
}

#[test]
fn a_directory_never_moves_into_itself() {
    let t = Tree::new();
    t.mkdir("/d");
    t.mkdir("/d/e");
    assert_eq!(rename(&t, "/d", "/d/x", Replace), Err(Errno::EINVAL));
    assert_eq!(rename(&t, "/d", "/d/e/x", Replace), Err(Errno::EINVAL));
    assert_eq!(rename(&t, "/d/e", "/d", Replace), Err(Errno::ENOTEMPTY));
    assert_eq!(rename(&t, "/d", "/d/e", Exchange), Err(Errno::EINVAL));
    assert_eq!(rename(&t, "/d/e", "/d", Exchange), Err(Errno::EINVAL));
}

#[test]
fn kinds_must_match_and_a_replaced_directory_must_be_empty() {
    let t = Tree::new();
    t.mkdir("/d");
    t.mkdir("/full");
    t.put("/full/f", b"");
    t.put("/f", b"");
    assert_eq!(rename(&t, "/f", "/d", Replace), Err(Errno::EISDIR));
    assert_eq!(rename(&t, "/d", "/f", Replace), Err(Errno::ENOTDIR));
    assert_eq!(rename(&t, "/d", "/full", Replace), Err(Errno::ENOTEMPTY));
    assert_eq!(rename(&t, "/f/", "/g", Replace), Err(Errno::ENOTDIR));
    assert_eq!(rename(&t, "/f", "/g/", Replace), Err(Errno::ENOTDIR));
    assert_eq!(rename(&t, "/full", "/d", Replace), Ok(()));
    assert!(t.stat("/d/f").is_ok());
    assert_eq!(t.stat("/").expect("root").nlink, 3);
}

#[test]
fn the_flags_refuse_or_swap() {
    let t = Tree::new();
    t.put("/f", b"file");
    t.mkdir("/d");
    t.put("/d/in", b"");
    assert_eq!(rename(&t, "/f", "/d", NoReplace), Err(Errno::EEXIST));
    assert_eq!(rename(&t, "/f", "/none", Exchange), Err(Errno::ENOENT));
    assert_eq!(rename(&t, "/f", "/d/in", Exchange), Ok(()));
    assert_eq!(t.get("/d/in").expect("in"), b"file");
    assert_eq!(rename(&t, "/f", "/d", Exchange), Ok(()));
    assert_eq!(t.get("/d").expect("d"), b"");
    assert_eq!(t.get("/f/in").expect("in"), b"file");
}

#[test]
fn renaming_a_name_onto_the_same_file_does_nothing() {
    let t = Tree::new();
    t.put("/a", b"");
    t.vfs
        .link(&t.root, t.root.path("/a"), t.root.path("/b"), false)
        .expect("link");
    assert_eq!(rename(&t, "/a", "/b", Replace), Ok(()));
    assert_eq!(rename(&t, "/a", "/a", Replace), Ok(()));
    assert!(t.stat("/a").is_ok() && t.stat("/b").is_ok());
    assert_eq!(rename(&t, "/none", "/b", Replace), Err(Errno::ENOENT));
    assert_eq!(rename(&t, "/a", "/.", Replace), Err(Errno::EBUSY));
    assert_eq!(rename(&t, "/a", "/.", NoReplace), Err(Errno::EEXIST));
}
