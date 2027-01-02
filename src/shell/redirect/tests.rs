//! What a line does to files.

use crate::vfs::api as vfs;

const NOTES: &[u8] = b"beta\nalpha\n";

fn run(line: &str) -> alloc::string::String {
    crate::drivers::uart::fake::take_output();
    crate::shell::execute_for_gui(line);
    crate::drivers::uart::fake::take_output()
}

fn setup() {
    vfs::init();
    let _ = vfs::mkdir("/tmp");
    assert!(vfs::write_file("/tmp/notes", NOTES).is_ok());
    assert!(vfs::write_file("/tmp/keep", b"keep").is_ok());
}

fn read(path: &str) -> alloc::vec::Vec<u8> {
    vfs::read_file(path).unwrap_or_default()
}

fn last_code() -> i32 {
    crate::shell::last_exit_code()
}

#[test]
fn text_commands_write_into_files_and_pipes() {
    let _guard = crate::test_support::serial_guard();
    setup();
    for (line, want) in [
        ("cat /tmp/notes > /tmp/out", "beta\nalpha\n"),
        ("cat /tmp/notes | tee /tmp/out", "beta\nalpha\n"),
        ("sort /tmp/notes > /tmp/out", "alpha\nbeta\n"),
        ("head -n 1 /tmp/notes > /tmp/out", "beta\n"),
        ("tail -n 1 /tmp/notes > /tmp/out", "alpha\n"),
        ("grep alp /tmp/notes > /tmp/out", "2: alpha\n"),
        ("cat < /tmp/notes | grep a | wc -l > /tmp/out", "   2\n"),
        ("sort < /tmp/notes | head -n 1 > /tmp/out", "alpha\n"),
        ("uniq /tmp/notes > /tmp/out", "beta\nalpha\n"),
        ("cut -f 1 /tmp/notes > /tmp/out", "beta\nalpha\n"),
    ] {
        run(line);
        assert_eq!(read("/tmp/out"), want.as_bytes(), "{line}");
    }
    for command in [
        "ls /tmp",
        "wc /tmp/notes",
        "find /tmp",
        "ps",
        "df",
        "uname",
        "date",
        "env",
    ] {
        assert!(vfs::write_file("/tmp/out", b"").is_ok());
        run(&alloc::format!("{command} > /tmp/out"));
        assert_eq!(last_code(), 0, "{command}");
        if command != "env" {
            assert!(!read("/tmp/out").is_empty(), "{command}");
        }
    }
    run("echo more >> /tmp/keep");
    assert_eq!(read("/tmp/keep"), b"keepmore\n");
}

#[test]
fn a_command_without_redirectable_output_leaves_the_target_alone() {
    let _guard = crate::test_support::serial_guard();
    setup();
    for line in [
        "home > /tmp/keep",
        "home >> /tmp/keep",
        "vi x > /tmp/keep",
        "home | tee /tmp/keep",
        "echo x | rm /tmp/keep",
        "echo x > /tmp/other | tee /tmp/keep",
    ] {
        let out = run(line);
        assert!(out.contains("nothing was run"), "{line}: {out:?}");
        assert_eq!(read("/tmp/keep"), b"keep", "{line}");
        assert_ne!(last_code(), 0, "{line}");
    }
}

#[test]
fn a_file_is_never_both_input_and_output() {
    let _guard = crate::test_support::serial_guard();
    setup();
    for line in [
        "cat /tmp/notes > /tmp/notes",
        "cat /tmp/notes | tee /tmp/notes",
        "cat /tmp/./notes >> /tmp/notes",
        "sort /tmp/notes > /tmp/notes",
        "grep a /tmp/notes | tee /tmp/notes",
    ] {
        let out = run(line);
        assert!(out.contains("input and the output"), "{line}: {out:?}");
        assert_eq!(read("/tmp/notes"), NOTES, "{line}");
        assert_ne!(last_code(), 0, "{line}");
    }
}

#[test]
fn a_failed_command_leaves_the_target_alone() {
    let _guard = crate::test_support::serial_guard();
    setup();
    for line in [
        "cat /tmp/missing > /tmp/keep",
        "cat /tmp/missing | tee /tmp/keep",
        "ls /tmp/missing > /tmp/keep",
        "find /tmp/missing > /tmp/keep",
        "grep zzz /tmp/notes | tee /tmp/keep",
        "sort > /tmp/keep",
    ] {
        run(line);
        assert_eq!(read("/tmp/keep"), b"keep", "{line}");
        assert_ne!(last_code(), 0, "{line}");
    }
}

/// A file the disk cannot give: its backing inode does not exist.
fn unloadable(path: &str) -> u64 {
    assert!(vfs::write_file(path, b"old").is_ok());
    let id = vfs::resolve_path(path).unwrap_or_default();
    vfs::set_node_backing(id, 99, u32::MAX);
    id
}

fn contents(id: u64) -> alloc::vec::Vec<u8> {
    vfs::get_node(id)
        .map(|n| n.data().to_vec())
        .unwrap_or_default()
}

#[test]
fn a_file_that_cannot_be_loaded_is_never_taken_for_empty() {
    let _guard = crate::test_support::serial_guard();
    setup();
    let _ = vfs::remove("/tmp/big");
    let _ = vfs::remove("/tmp/copy");
    let id = unloadable("/tmp/big");
    assert!(vfs::read_file("/tmp/big").is_err());
    assert!(vfs::open("/tmp/big", vfs::O_WRONLY | vfs::O_APPEND).is_err());
    assert!(vfs::write_file("/tmp/big", b"new").is_err());
    assert!(vfs::truncate("/tmp/big", 1).is_err());
    for line in [
        "echo new >> /tmp/big",
        "echo new > /tmp/big",
        "echo new | tee /tmp/big",
        "cat /tmp/big",
        "cat /tmp/big > /tmp/copy",
        "cp /tmp/big /tmp/copy",
        "cp /tmp/notes /tmp/big",
        "touch /tmp/big",
    ] {
        run(line);
        assert_ne!(last_code(), 0, "{line}");
        assert_eq!(contents(id), b"old", "{line}");
        assert!(vfs::stat("/tmp/copy").is_none(), "{line}");
    }
    vfs::set_node_backing(id, 0, 0);
}

#[test]
fn a_list_that_cannot_be_read_is_not_rewritten() {
    let _guard = crate::test_support::serial_guard();
    setup();
    let _ = vfs::mkdir("/etc");
    let bytes = b"caf\xe9:x:1:\n";
    let before = vfs::read_file("/etc/group").ok();
    assert!(vfs::write_file("/etc/group", bytes).is_ok());
    run("groupadd extra");
    // Boot must not put the default list over it either.
    crate::users::init();
    let after = read("/etc/group");
    match before {
        Some(data) => assert!(vfs::write_file("/etc/group", &data).is_ok()),
        None => assert!(vfs::remove("/etc/group").is_ok()),
    }
    assert_eq!(after, bytes);
    assert_ne!(last_code(), 0);
}

#[test]
fn redirecting_into_the_host_share_is_refused_by_name() {
    let _guard = crate::test_support::serial_guard();
    setup();
    for line in ["echo x > /share/note", "echo x >> /share/note"] {
        let out = run(line);
        assert!(out.contains("/share is not supported"), "{line}: {out:?}");
        assert_ne!(last_code(), 0, "{line}");
    }
}

/// A line, what `/tmp/out` then holds, and the status.
#[test]
fn lists_status_variables_and_globs_behave_as_in_sh() {
    let _guard = crate::test_support::serial_guard();
    setup();
    for (line, want, code) in [
        ("echo a > /tmp/out && echo b >> /tmp/out", "a\nb\n", 0),
        ("false && echo no > /tmp/out; echo $? > /tmp/out", "1\n", 0),
        ("false || echo yes > /tmp/out", "yes\n", 0),
        ("true || echo no > /tmp/out", "", 0),
        ("echo x > /tmp/out; false", "x\n", 1),
        (
            "N=hi; M=\"$N there\"; echo \"$M\" > /tmp/out",
            "hi there\n",
            0,
        ),
        ("cd /tmp; echo k* n*s > out; cd /", "keep notes\n", 0),
        ("cat /tmp/missing 2> /tmp/out", "cat: /tmp/missing: ", 1),
        ("cat /tmp/missing > /tmp/out 2>&1", "cat: /tmp/missing: ", 1),
        ("echo ok > /tmp/out 2>/dev/null", "ok\n", 0),
        ("echo -n x > /tmp/out", "x", 0),
    ] {
        assert!(vfs::write_file("/tmp/out", b"").is_ok());
        run(line);
        let got = alloc::string::String::from_utf8_lossy(&read("/tmp/out")).into_owned();
        assert!(
            got.starts_with(want) && (!want.is_empty() || got.is_empty()),
            "{line}: {got:?}"
        );
        assert_eq!(last_code(), code, "{line}");
    }
}

#[test]
fn an_unsupported_line_runs_nothing_and_says_why() {
    let _guard = crate::test_support::serial_guard();
    setup();
    for line in [
        "echo x > /tmp/keep; cat << EOF",
        "rm /tmp/keep &",
        "echo x > /tmp/keep && for i in 1; do x; done",
        "rm /tmp/keep; echo $(date)",
        "echo x > /tmp/keep; home > /tmp/other",
        "rm /tmp/keep; run x && echo done",
        "N=1 rm /tmp/keep",
    ] {
        let out = run(line);
        assert!(out.contains("nothing was run"), "{line}: {out:?}");
        assert_eq!(read("/tmp/keep"), b"keep", "{line}");
        assert_ne!(last_code(), 0, "{line}");
    }
}

#[test]
fn a_glob_reaches_a_file_command_whole() {
    let _guard = crate::test_support::serial_guard();
    setup();
    let _ = vfs::mkdir("/tmp/g");
    for name in ["/tmp/g/1.x", "/tmp/g/2.x", "/tmp/g/3.y"] {
        assert!(vfs::write_file(name, b"1").is_ok());
    }
    run("rm /tmp/g/*.x");
    assert!(vfs::stat("/tmp/g/1.x").is_none() && vfs::stat("/tmp/g/2.x").is_none());
    assert!(vfs::stat("/tmp/g/3.y").is_some());
}
