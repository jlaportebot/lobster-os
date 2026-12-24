//! Where a command's output goes: the console, a pipe or a file.
//!
//! A file is written only after its command has succeeded, from output held in
//! memory, so a refused or failed command leaves it as it was. No temporary
//! file and rename: [`vfs::rename`] does not replace an existing name.

use crate::cmdline::{Redirect, Stage};
use crate::drivers::uart::Uart10;
use crate::fs::vfs::{self, VfsError};
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

/// The commands that write all their output through [`ShellOut`]: only theirs
/// can be redirected or piped.
const OUTPUT_COMMANDS: &[&str] = &[
    "?",
    "aspace",
    "cat",
    "clear",
    "clip",
    "cpu",
    "cursor",
    "cut",
    "date",
    "df",
    "dmesg",
    "echo",
    "env",
    "find",
    "frames",
    "free",
    "grep",
    "head",
    "help",
    "hist",
    "history",
    "kill",
    "ls",
    "mem",
    "memory",
    "printenv",
    "procs",
    "ps",
    "scrollpos",
    "sort",
    "tail",
    "tee",
    "term",
    "timer",
    "uname",
    "uniq",
    "uptime",
    "ver",
    "version",
    "wc",
    "wins",
];

/// The commands that read the files their arguments name.
const FILE_READERS: &[&str] = &["cat", "cut", "grep", "head", "sort", "tail", "uniq", "wc"];

/// Why none of this line may run, if a redirect or pipe in it would lose data.
pub(super) fn refusal(stages: &[Stage<'_>]) -> Option<String> {
    stages
        .iter()
        .enumerate()
        .filter(|(_, stage)| stage.argc > 0)
        .find_map(|(index, stage)| stage_refusal(stage, index > 0, index + 1 != stages.len()))
        .or_else(|| into_share(stages))
        .or_else(|| overwritten_input(stages))
}

/// The host share is not part of the VFS, where redirected output is written.
fn into_share(stages: &[Stage<'_>]) -> Option<String> {
    stages
        .iter()
        .filter_map(|stage| target_of(&stage.stdout))
        .map(|target| super::normalize_path(&super::resolve_path(target)))
        .find(|path| path == "/share" || path.starts_with("/share/"))
        .map(|path| alloc::format!("{path}: redirecting into /share is not supported"))
}

/// Why one command cannot take the place it has in the line.
fn stage_refusal(stage: &Stage<'_>, is_fed: bool, is_feeding: bool) -> Option<String> {
    let name = stage.args[0];
    let is_redirected = target_of(&stage.stdout).is_some();
    let reason = if is_fed && name != "tee" {
        "cannot read from a pipe; only tee can"
    } else if (is_redirected || is_feeding) && !OUTPUT_COMMANDS.contains(&name) {
        "its output cannot be redirected or piped"
    } else if is_redirected && is_feeding {
        "its output is redirected, so there is nothing to pipe"
    } else {
        return None;
    };
    Some(alloc::format!("{name}: {reason}"))
}

/// The file a redirect writes.
fn target_of<'a>(redirect: &Redirect<'a>) -> Option<&'a str> {
    match redirect {
        Redirect::Write(path) | Redirect::Append(path) => Some(path),
        Redirect::None | Redirect::Read(_) => None,
    }
}

/// The files a command writes: its redirect, and what `tee` names.
fn targets<'s, 'a>(stage: &'s Stage<'a>) -> impl Iterator<Item = &'a str> + 's {
    let tee = (stage.argc > 1 && stage.args[0] == "tee").then(|| stage.args[1]);
    target_of(&stage.stdout).into_iter().chain(tee)
}

/// The arguments of a command that may name files it reads.
fn sources<'s, 'a>(stage: &'s Stage<'a>) -> &'s [&'a str] {
    if !FILE_READERS.contains(&stage.args[0]) {
        return &[];
    }
    // The first argument of `grep` is its pattern.
    let first = if stage.args[0] == "grep" { 2 } else { 1 };
    stage.args.get(first..stage.argc).unwrap_or(&[])
}

/// Refuse a line that reads a file it also writes.
fn overwritten_input(stages: &[Stage<'_>]) -> Option<String> {
    stages
        .iter()
        .flat_map(sources)
        .find(|source| {
            stages
                .iter()
                .flat_map(targets)
                .any(|target| is_same_file(source, target))
        })
        .map(|source| alloc::format!("{source}: is both the input and the output"))
}

/// Whether two paths name one existing file.
fn is_same_file(a: &str, b: &str) -> bool {
    let full = |path: &str| super::normalize_path(&super::resolve_path(path));
    let inode =
        |path: &str| vfs::stat(&crate::fs::prefix_map::rewrite(path)).map(|meta| meta.inode_id);
    let (a, b) = (full(a), full(b));
    a == b || inode(&a).is_some_and(|a| inode(&b) == Some(a))
}

/// The output of one command. Builtins print through this.
pub(super) enum ShellOut {
    /// Straight to the console.
    Console,
    /// Held for a file or the next command of a pipeline.
    Captured(RefCell<Vec<u8>>),
}

impl ShellOut {
    /// The sink for a command with this redirect; `pipes_on`: another follows.
    pub(super) fn new(redirect: &Redirect<'_>, pipes_on: bool) -> Self {
        if pipes_on || target_of(redirect).is_some() {
            return Self::Captured(RefCell::new(Vec::new()));
        }
        Self::Console
    }

    /// Print text; a file or pipe gets plain line feeds.
    pub(super) fn puts(&self, s: &str) {
        match self {
            Self::Console => self.write_bytes(s.as_bytes()),
            Self::Captured(_) => self.write_bytes(s.replace("\r\n", "\n").as_bytes()),
        }
    }

    /// Pass bytes on unchanged.
    pub(super) fn write_bytes(&self, bytes: &[u8]) {
        match self {
            // Mirrored so that it shows in the Terminal window.
            Self::Console => {
                crate::console::with_terminal_mirror(|| Uart10::puts_bytes(bytes));
            }
            Self::Captured(data) => data.borrow_mut().extend_from_slice(bytes),
        }
    }

    /// Deliver what was held once the command has ended with `code`. Returns
    /// the line's exit code and the input of the next command.
    pub(super) fn finish(self, redirect: &Redirect<'_>, code: i32) -> (i32, Vec<u8>) {
        let Self::Captured(data) = self else {
            return (code, Vec::new());
        };
        let data = data.into_inner();
        if code != 0 {
            // Nothing is written; show what would otherwise be lost.
            Self::Console.write_bytes(&data);
            return (code, Vec::new());
        }
        let Some(path) = target_of(redirect) else {
            return (code, data);
        };
        let path = super::resolve_path(path);
        let is_append = matches!(redirect, Redirect::Append(_));
        match save(&path, data, is_append) {
            Ok(()) => (0, Vec::new()),
            Err(err) => {
                Uart10::puts(&alloc::format!("cannot write {path}: {err:?}\r\n"));
                (1, Vec::new())
            }
        }
    }
}

/// Write a redirect's output to `path`, if the caller may write there.
fn save(path: &str, mut data: Vec<u8>, is_append: bool) -> Result<(), VfsError> {
    // Opening checks the permission, which `write_file` does not.
    vfs::close(vfs::open(path, vfs::O_WRONLY | vfs::O_CREAT)?)?;
    if is_append {
        let mut all = vfs::read_file(path)?;
        all.append(&mut data);
        data = all;
    }
    vfs::write_file(path, &data).map(|_| ())
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use crate::fs::vfs;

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
        // SAFETY: host tests hold the serial guard, so nothing else writes it.
        unsafe { crate::shell::LAST_EXIT_CODE }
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
            "pwd > /tmp/keep",
            "pwd >> /tmp/keep",
            "vi x > /tmp/keep",
            "pwd | tee /tmp/keep",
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
}
