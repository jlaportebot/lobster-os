//! Open file descriptions and the descriptor table.

use super::fs::{rest, Tree};
use crate::vfs::fdtable::FdTable;
use crate::vfs::file::Whence;
use crate::vfs::open::flags::*;
use crate::vfs::types::Errno;
use alloc::sync::Arc;
use alloc::vec::Vec;

#[test]
fn an_unlinked_file_lives_until_its_last_close() {
    let t = Tree::new();
    t.put("/f", b"kept");
    let file = t.open("/f", O_RDWR).expect("open");
    let free = || t.vfs.statfs(&t.root, t.root.path("/")).expect("statfs");
    t.vfs.unlink(&t.root, t.root.path("/f")).expect("unlink");
    assert_eq!(t.stat("/f").map(drop), Err(Errno::ENOENT));
    assert_eq!(file.stat().expect("stat").nlink, 0);
    assert_eq!(rest(&file), b"kept");
    assert_eq!(file.write(b"!"), Ok(1));
    let before = free();
    drop(file);
    let after = free();
    assert_eq!(after.bfree, before.bfree + 1);
    assert_eq!(after.ffree, before.ffree + 1);
}

#[test]
fn concurrent_appends_never_overwrite_each_other() {
    let t = Tree::new();
    let files: Vec<_> = (0..4)
        .map(|_| t.open("/log", O_WRONLY | O_CREAT | O_APPEND).expect("open"))
        .collect();
    std::thread::scope(|scope| {
        for (i, file) in files.iter().enumerate() {
            scope.spawn(move || {
                for _ in 0..200 {
                    assert_eq!(file.write(&[b'a' + i as u8; 7]), Ok(7));
                }
            });
        }
    });
    let data = t.get("/log").expect("read");
    assert_eq!(data.len(), 4 * 200 * 7);
    assert!(data.chunks(7).all(|c| c.iter().all(|&b| b == c[0])));
}

#[test]
fn exclusive_creation_fails_on_any_existing_name() {
    let t = Tree::new();
    let flags = O_WRONLY | O_CREAT | O_EXCL;
    assert!(t.open("/f", flags).is_ok());
    assert_eq!(t.open("/f", flags).map(drop), Err(Errno::EEXIST));
    t.vfs
        .symlink(&t.root, b"gone", t.root.path("/l"))
        .expect("symlink");
    assert_eq!(t.open("/l", flags).map(drop), Err(Errno::EEXIST));
    // `.` and `..` exist too.
    assert_eq!(t.open("/.", flags).map(drop), Err(Errno::EEXIST));
    let again = t.open("/..", O_RDONLY | O_CREAT).map(drop);
    assert_eq!(again, Err(Errno::EISDIR));
    assert!(t.open("/l", O_WRONLY | O_CREAT).is_ok());
    assert!(t.stat("/gone").is_ok());
}

#[test]
fn open_checks_the_kind_and_the_flags() {
    let t = Tree::new();
    t.mkdir("/d");
    t.put("/f", b"x");
    t.vfs
        .symlink(&t.root, b"d", t.root.path("/l"))
        .expect("symlink");
    let open = |p: &str, flags| t.open(p, flags).map(drop);
    assert_eq!(open("/d", O_WRONLY), Err(Errno::EISDIR));
    assert_eq!(open("/d", O_RDONLY | O_TRUNC), Err(Errno::EISDIR));
    assert_eq!(open("/d", O_RDONLY | O_CREAT), Err(Errno::EISDIR));
    assert_eq!(open("/new/", O_WRONLY | O_CREAT), Err(Errno::EISDIR));
    assert_eq!(open("/f", O_DIRECTORY), Err(Errno::ENOTDIR));
    assert_eq!(open("/l", O_NOFOLLOW), Err(Errno::ELOOP));
    assert_eq!(open("/l", O_NOFOLLOW | O_DIRECTORY), Err(Errno::ENOTDIR));
    assert_eq!(open("/l/", O_NOFOLLOW), Ok(()));
    let dir = t.open("/d", O_RDONLY).expect("dir");
    assert_eq!(dir.read(&mut [0; 4]), Err(Errno::EISDIR));
}

#[test]
fn the_access_mode_limits_what_a_file_can_do() {
    let t = Tree::new();
    t.put("/f", b"x");
    let read = t.open("/f", O_RDONLY).expect("r");
    let write = t.open("/f", O_WRONLY).expect("w");
    assert_eq!(read.write(b"y"), Err(Errno::EBADF));
    assert_eq!(write.read(&mut [0; 1]), Err(Errno::EBADF));
    assert_eq!(read.truncate(0), Err(Errno::EINVAL));
    assert_eq!(read.seek(-1, Whence::Set), Err(Errno::EINVAL));
    assert_eq!(read.seek(0, Whence::Data), Ok(0));
    assert_eq!(read.seek(0, Whence::Hole), Ok(1));
    assert_eq!(read.seek(1, Whence::Data), Err(Errno::ENXIO));
}

#[test]
fn an_empty_write_moves_nothing() {
    let t = Tree::new();
    t.put("/f", b"abc");
    let file = t.open("/f", O_RDWR | O_APPEND).expect("open");
    assert_eq!(file.write(b""), Ok(0));
    assert_eq!(file.seek(0, Whence::Current), Ok(0));
}

#[test]
fn writing_as_a_stranger_clears_the_set_id_bits() {
    let t = Tree::new();
    t.put("/f", b"x");
    t.vfs
        .chmod(&t.root, t.root.path("/f"), 0o6777)
        .expect("chmod");
    let user = t.user(5);
    let file = t
        .vfs
        .open(&user, user.path("/f"), O_WRONLY, 0)
        .expect("open");
    assert_eq!(file.write(b"y"), Ok(1));
    assert_eq!(file.stat().expect("stat").mode & 0o7777, 0o777);
}

#[test]
fn descriptors_take_the_lowest_free_number() {
    let t = Tree::new();
    t.put("/f", b"abc");
    let file = t.open("/f", O_RDONLY).expect("open");
    let mut fds = FdTable::new(8);
    for want in 0..3 {
        assert_eq!(fds.insert(file.clone(), false), Ok(want));
    }
    assert!(fds.close(1).is_ok());
    assert_eq!(fds.close(1).map(drop), Err(Errno::EBADF));
    assert_eq!(fds.dup(0), Ok(1));
    assert_eq!(fds.insert_from(file.clone(), 5, false), Ok(5));
    assert_eq!(fds.insert_from(file.clone(), 8, false), Err(Errno::EINVAL));
    for _ in 0..4 {
        fds.insert(file.clone(), false).expect("room");
    }
    assert_eq!(fds.insert(file, false), Err(Errno::EMFILE));
}

#[test]
fn duplicates_share_the_offset_and_fork_shares_descriptions() {
    let t = Tree::new();
    t.put("/f", b"abc");
    let mut fds = FdTable::default();
    let fd = fds
        .insert(t.open("/f", O_RDONLY).expect("open"), true)
        .expect("fd");
    assert!(fds.dup3(fd, 9, false).expect("dup3").is_none());
    assert_eq!(fds.dup3(fd, fd, false).map(drop), Err(Errno::EINVAL));
    assert_eq!(fds.dup2(fd, fd).map(drop), Ok(()));
    let child = fds.clone();
    let mut byte = [0];
    fds.get(9).expect("9").read(&mut byte).expect("read");
    let shared = child.get(fd).expect("child");
    assert_eq!(shared.seek(0, Whence::Current), Ok(1));
    assert!(Arc::ptr_eq(&shared, &fds.get(fd).expect("fd")));
    assert_eq!(fds.close_on_exec().len(), 1);
    assert_eq!(fds.get(fd).map(drop), Err(Errno::EBADF));
    assert!(fds.get(9).is_ok());
}
