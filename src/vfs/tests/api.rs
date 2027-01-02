//! Host tests for `crate::vfs::api` (global mounts, atomic write_file, FD compat).

use crate::sync::spinlock::Spinlock;
use crate::vfs::api;
use crate::vfs::types::FileKind;

/// Serialize tests that reset the global VFS via `api::init()`.
static API_TEST_LOCK: Spinlock<()> = Spinlock::new(());

#[test]
fn api_init_mounts_and_bootstrap_home() {
    let _guard = API_TEST_LOCK.lock();
    api::init();
    assert!(api::exists("/tmp"));
    assert!(api::exists("/etc"));
    assert!(api::exists("/home/user"));
    assert!(api::exists("/proc/version"));
    assert!(api::exists("/dev"));
    assert!(api::exists("/sys"));

    let ver = api::read_file("/proc/version").expect("read /proc/version");
    assert!(ver.starts_with(b"LobsterOS"));

    api::bootstrap_home();
    let welcome = api::read_file("/home/user/welcome.txt").expect("welcome.txt");
    assert_eq!(welcome, b"Welcome to LobsterOS!\n");
}

#[test]
fn api_atomic_write_file_replaces_and_leaves_no_tmp() {
    let _guard = API_TEST_LOCK.lock();
    api::init();
    api::mkdir("/etc/test").expect("mkdir");
    let path = "/etc/test/settings.conf";
    api::write_file(path, b"theme=dark\n").expect("first write");
    assert_eq!(api::read_file(path).expect("read 1"), b"theme=dark\n");

    api::write_file(path, b"theme=light\nscale=2\n").expect("second write");
    assert_eq!(
        api::read_file(path).expect("read 2"),
        b"theme=light\nscale=2\n"
    );

    let entries = api::list_dir("/etc/test").expect("list_dir");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, b"settings.conf");

    let st = api::stat(path).expect("stat");
    assert_eq!(st.mode & 0o170000, FileKind::Regular.mode_bits());
    assert_eq!(st.size, 20);
}

#[test]
fn api_write_if_missing_and_if_changed() {
    let _guard = API_TEST_LOCK.lock();
    api::init();
    let path = "/tmp/flag.txt";
    assert!(api::write_file_if_missing(path, b"one").expect("missing 1"));
    assert!(!api::write_file_if_missing(path, b"two").expect("missing 2"));
    assert_eq!(api::read_file(path).expect("read"), b"one");

    assert!(!api::write_file_if_changed(path, b"one").expect("unchanged"));
    assert!(api::write_file_if_changed(path, b"two").expect("changed"));
    assert_eq!(api::read_file(path).expect("read 2"), b"two");
}

#[test]
fn api_fd_compat_open_write_seek_read_close() {
    let _guard = API_TEST_LOCK.lock();
    api::init();
    let fd = api::open("/tmp/fdtest.bin", api::O_RDWR | api::O_CREAT | api::O_TRUNC).expect("open");
    let n = api::write(fd, b"hello vfs").expect("write");
    assert_eq!(n, 9);
    api::fsync(fd).expect("fsync");
    let pos = api::seek(fd, 0, 0).expect("seek");
    assert_eq!(pos, 0);
    let mut buf = [0u8; 16];
    let r = api::read(fd, &mut buf).expect("read");
    assert_eq!(&buf[..r], b"hello vfs");
    let st = api::fstat(fd).expect("fstat");
    assert_eq!(st.size, 9);
    api::close(fd).expect("close");
}

#[test]
fn api_rename_symlink_remove() {
    let _guard = API_TEST_LOCK.lock();
    api::init();
    api::write_file("/tmp/a.txt", b"alpha").expect("write");
    api::rename("/tmp/a.txt", "/tmp/b.txt").expect("rename");
    assert!(!api::exists("/tmp/a.txt"));
    assert_eq!(api::read_file("/tmp/b.txt").expect("read"), b"alpha");

    api::symlink("/tmp/b.txt", "/tmp/link.txt").expect("symlink");
    assert_eq!(
        api::readlink("/tmp/link.txt").expect("readlink"),
        "/tmp/b.txt"
    );
    assert_eq!(api::read_file("/tmp/link.txt").expect("follow"), b"alpha");

    api::remove("/tmp/link.txt").expect("rm link");
    api::remove("/tmp/b.txt").expect("rm file");
    assert!(!api::exists("/tmp/b.txt"));
}
