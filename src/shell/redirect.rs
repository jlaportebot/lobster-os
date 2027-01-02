//! Where a command's output and messages go: the console, a pipe or a file.
//!
//! A file that takes only output is written after its command has succeeded,
//! from output held in memory, so a refused or failed command leaves it as it
//! was. A file that takes messages (`2>`) is always written. No temporary file
//! and rename: [`vfs::rename`] does not replace an existing name.

use super::table::Io;
use crate::drivers::uart::Uart10;
use crate::vfs::api::{self, VfsError};
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

/// A file a redirect writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Target {
    /// The full path.
    pub path: String,
    /// `>>` rather than `>`.
    pub is_append: bool,
}

/// Where standard output goes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum Output {
    #[default]
    Console,
    Pipe,
    File(Target),
}

/// Where messages go.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum Messages {
    #[default]
    Console,
    /// With the output (`2>&1`).
    WithOutput,
    File(Target),
}

/// One command with its words expanded, ready to run.
#[derive(Debug, Default)]
pub(super) struct Stage {
    pub args: Vec<String>,
    /// The file named by `<`.
    pub input: Option<String>,
    pub output: Output,
    pub messages: Messages,
}

/// How a command is joined to the rest of its line.
#[derive(Debug, Clone, Copy)]
pub(super) struct Wiring {
    pub is_piped_into: bool,
    pub reads_file: bool,
    pub is_redirected: bool,
    pub is_feeding: bool,
}

/// Why a command cannot take the place it has in the line.
pub(super) fn misplaced(name: &str, io: Option<Io>, wiring: Wiring) -> Option<String> {
    let io = io.unwrap_or(Io::Console);
    let is_fed = wiring.is_piped_into || wiring.reads_file;
    let reason = if wiring.is_piped_into && wiring.reads_file {
        "cannot read both a pipe and a file"
    } else if is_fed && io != Io::Filters {
        "cannot read from a pipe or <"
    } else if (wiring.is_redirected || wiring.is_feeding) && io == Io::Console {
        "its output cannot be redirected or piped"
    } else {
        return None;
    };
    Some(alloc::format!("{name}: {reason}"))
}

/// Why none of this pipeline may run, if a redirect in it would lose data.
pub(super) fn refusal(stages: &[Stage]) -> Option<String> {
    into_share(stages).or_else(|| overwritten_input(stages))
}

fn redirected(stage: &Stage) -> impl Iterator<Item = &str> {
    let output = match &stage.output {
        Output::File(target) => Some(target.path.as_str()),
        _ => None,
    };
    let messages = match &stage.messages {
        Messages::File(target) => Some(target.path.as_str()),
        _ => None,
    };
    output.into_iter().chain(messages)
}

/// The host share is not part of the VFS, where redirected output is written.
fn into_share(stages: &[Stage]) -> Option<String> {
    stages
        .iter()
        .flat_map(redirected)
        .find(|path| *path == "/share" || path.starts_with("/share/"))
        .map(|path| alloc::format!("{path}: redirecting into /share is not supported"))
}

/// The files a command writes: its redirects, and what `tee` names.
fn targets(stage: &Stage) -> impl Iterator<Item = &str> {
    let is_tee = stage.args.first().is_some_and(|name| name == "tee");
    let named = stage.args.iter().skip(1).filter(move |_| is_tee);
    redirected(stage).chain(named.map(String::as_str))
}

/// The arguments of a command that may name files it reads.
fn sources(stage: &Stage) -> impl Iterator<Item = &str> {
    let name = stage.args.first().map_or("", String::as_str);
    let is_reader = name != "tee" && super::table::find(name).is_some_and(|b| b.io == Io::Filters);
    // The first argument of `grep` is its pattern.
    let first = if name == "grep" { 2 } else { 1 };
    let named = stage.args.iter().skip(first).filter(move |_| is_reader);
    named.map(String::as_str).chain(stage.input.as_deref())
}

/// Refuse a pipeline that reads a file it also writes.
fn overwritten_input(stages: &[Stage]) -> Option<String> {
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
pub(super) struct ShellOut {
    output: Output,
    messages: Messages,
    held: RefCell<Vec<u8>>,
    held_messages: RefCell<Vec<u8>>,
}

fn to_console(bytes: &[u8]) {
    // Mirrored so that it shows in the Terminal window.
    crate::console::with_terminal_mirror(|| Uart10::puts_bytes(bytes));
}

impl ShellOut {
    pub(super) fn new(output: Output, messages: Messages) -> Self {
        Self {
            output,
            messages,
            held: RefCell::new(Vec::new()),
            held_messages: RefCell::new(Vec::new()),
        }
    }

    /// Whether output goes to the screen.
    pub(super) fn is_console(&self) -> bool {
        self.output == Output::Console
    }

    /// Print text; a file or pipe gets plain line feeds.
    pub(super) fn puts(&self, s: &str) {
        if self.is_console() {
            self.write_bytes(s.as_bytes());
        } else {
            self.write_bytes(s.replace("\r\n", "\n").as_bytes());
        }
    }

    /// Pass bytes on unchanged.
    pub(super) fn write_bytes(&self, bytes: &[u8]) {
        if self.is_console() {
            to_console(bytes);
        } else {
            self.held.borrow_mut().extend_from_slice(bytes);
        }
    }

    /// Print one line of a message (standard error).
    pub(super) fn err(&self, message: &str) {
        match self.messages {
            Messages::Console => Uart10::puts(&alloc::format!("{message}\r\n")),
            Messages::WithOutput => self.puts(&alloc::format!("{message}\n")),
            Messages::File(_) => {
                let mut held = self.held_messages.borrow_mut();
                held.extend_from_slice(message.as_bytes());
                held.push(b'\n');
            }
        }
    }

    /// Deliver what was held once the command has ended with `code`. Returns
    /// the exit status and the input of the next command.
    pub(super) fn finish(self, mut code: i32) -> (i32, Vec<u8>) {
        let data = self.held.into_inner();
        let mut piped = Vec::new();
        match &self.output {
            Output::Console => {}
            Output::File(target) if code == 0 || self.messages == Messages::WithOutput => {
                code = written(target, data, code);
            }
            Output::Pipe if code == 0 => piped = data,
            // Nothing is written; show what would otherwise be lost.
            _ => to_console(&data),
        }
        if let Messages::File(target) = &self.messages {
            code = written(target, self.held_messages.into_inner(), code);
        }
        (code, piped)
    }
}

/// Write one redirect's file; the status of the command after trying.
fn written(target: &Target, data: Vec<u8>, code: i32) -> i32 {
    match save(target, data) {
        Ok(()) => code,
        Err(err) => {
            let path = &target.path;
            Uart10::puts(&alloc::format!("cannot write {path}: {err:?}\r\n"));
            1
        }
    }
}

/// Write to the target, if the caller may write there.
fn save(target: &Target, mut data: Vec<u8>) -> Result<(), VfsError> {
    let path = target.path.as_str();
    if path == "/dev/null" {
        return Ok(());
    }
    // Opening checks the permission, which `write_file` does not.
    vfs::close(vfs::open(path, vfs::O_WRONLY | vfs::O_CREAT)?)?;
    if target.is_append {
        let mut all = vfs::read_file(path)?;
        all.append(&mut data);
        data = all;
    }
    vfs::write_file(path, &data).map(|_| ())
}

#[cfg(all(test, feature = "std"))]
mod tests;
