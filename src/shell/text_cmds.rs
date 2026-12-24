//! The text commands: what they print can be redirected and piped. Messages go
//! to the console; a failed command returns a non-zero code.

use super::redirect::ShellOut;
use super::{cwd, parse_usize, resolve_path};
use crate::cmdline::MAX_ARGS;
use crate::drivers::uart::Uart10;
use crate::fs::vfs::{self, DirEntry};
use alloc::string::String;
use alloc::vec::Vec;

/// Lines `head` and `tail` show without `-n`.
const DEFAULT_LINES: usize = 10;
/// Directory levels `find` walks down.
const MAX_FIND_DEPTH: usize = 8;
/// Width at which the short `ls` listing starts a new row.
const LS_ROW_WIDTH: usize = 60;

/// Say how a command is used; returns its exit code.
fn usage(text: &str) -> i32 {
    Uart10::puts(&alloc::format!("Usage: {text}\r\n"));
    1
}

/// The bytes of the file `name`, or the exit code after saying why not.
fn read_bytes(command: &str, name: &str) -> Result<Vec<u8>, i32> {
    let path = resolve_path(name);
    vfs::read_file(&path).map_err(|err| {
        crate::println!("{command}: {path}: {err:?}");
        1
    })
}

/// Like [`read_bytes`] for commands that work on lines of text.
fn read_text(command: &str, name: &str) -> Result<String, i32> {
    String::from_utf8(read_bytes(command, name)?).map_err(|_| {
        crate::println!("{command}: {name}: not a text file");
        1
    })
}

/// Print one line to `out`.
fn line(out: &ShellOut, text: &str) {
    out.write_bytes(text.as_bytes());
    out.write_bytes(b"\n");
}

/// `cat <file>`: the file, byte for byte.
pub(super) fn cat(args: [&str; MAX_ARGS], argc: usize, out: &ShellOut) -> i32 {
    if argc < 2 {
        return usage("cat <path>");
    }
    let data = match read_bytes("cat", args[1]) {
        Ok(data) => data,
        Err(code) => return code,
    };
    out.write_bytes(&data);
    // Keep the prompt on a line of its own.
    if matches!(out, ShellOut::Console) && data.last().is_some_and(|&last| last != b'\n') {
        out.write_bytes(b"\r\n");
    }
    0
}

/// `ls [-la] [path...]`.
pub(super) fn ls(args: [&str; MAX_ARGS], argc: usize, out: &ShellOut) -> i32 {
    let (mut is_long, mut shows_all, mut paths) = (false, false, Vec::new());
    for &arg in args.iter().take(argc).skip(1) {
        match arg.strip_prefix('-') {
            Some(flags) if !flags.is_empty() => {
                is_long |= flags.contains('l');
                shows_all |= flags.contains('a');
            }
            _ => paths.push(resolve_path(arg)),
        }
    }
    if paths.is_empty() {
        paths.push(String::from(cwd()));
    }
    let mut code = 0;
    for path in &paths {
        let mut entries = match vfs::list_dir(path) {
            Ok(entries) => entries,
            Err(err) => {
                crate::println!("ls: {path}: {err:?}");
                code = 1;
                continue;
            }
        };
        entries.retain(|e| shows_all || !e.name_str().starts_with('.'));
        if paths.len() > 1 {
            line(out, &alloc::format!("\n{path}:"));
        }
        if is_long {
            ls_long(&entries, out);
        } else {
            ls_short(&entries, out);
        }
    }
    code
}

/// One entry per row with type, size and owner.
fn ls_long(entries: &[DirEntry], out: &ShellOut) {
    line(out, &alloc::format!("total {}", entries.len()));
    for entry in entries {
        let (kind, marker) = if entry.is_dir { ('d', "/") } else { ('-', "") };
        line(
            out,
            &alloc::format!(
                "{kind}rw-r--r--  {:4} {}:{} {}{marker}",
                entry.size,
                entry.uid,
                entry.gid,
                entry.name_str()
            ),
        );
    }
}

/// Names only, several to a row.
fn ls_short(entries: &[DirEntry], out: &ShellOut) {
    let mut row = String::new();
    for entry in entries {
        row.push_str(entry.name_str());
        row.push_str(if entry.is_dir { "/  " } else { "   " });
        if row.len() > LS_ROW_WIDTH {
            line(out, row.trim_end());
            row.clear();
        }
    }
    if !row.is_empty() {
        line(out, row.trim_end());
    }
}

/// The line count and file of `head` and `tail`.
fn count_and_file<'a>(args: &[&'a str]) -> (usize, Option<&'a str>) {
    let (mut count, mut file) = (DEFAULT_LINES, None);
    let mut words = args.iter().skip(1);
    while let Some(&word) = words.next() {
        let number = match word.strip_prefix("-n") {
            Some("") => words.next().copied(),
            Some(joined) => Some(joined),
            None if word == "--lines" => words.next().copied(),
            None => {
                file = Some(word);
                continue;
            }
        };
        count = number.and_then(parse_usize).unwrap_or(DEFAULT_LINES);
    }
    (count, file)
}

/// `head [-n N] <file>`.
pub(super) fn head(args: [&str; MAX_ARGS], argc: usize, out: &ShellOut) -> i32 {
    let (count, Some(name)) = count_and_file(&args[..argc]) else {
        return usage("head [-n N] <file>");
    };
    match read_text("head", name) {
        Ok(text) => {
            text.lines().take(count).for_each(|l| line(out, l));
            0
        }
        Err(code) => code,
    }
}

/// `tail [-n N] <file>`.
pub(super) fn tail(args: [&str; MAX_ARGS], argc: usize, out: &ShellOut) -> i32 {
    let (count, Some(name)) = count_and_file(&args[..argc]) else {
        return usage("tail [-n N] <file>");
    };
    match read_text("tail", name) {
        Ok(text) => {
            let skipped = text.lines().count().saturating_sub(count);
            text.lines().skip(skipped).for_each(|l| line(out, l));
            0
        }
        Err(code) => code,
    }
}

/// `wc <file>`: lines, words and bytes.
pub(super) fn wc(args: [&str; MAX_ARGS], argc: usize, out: &ShellOut) -> i32 {
    if argc < 2 {
        return usage("wc <file>");
    }
    let data = match read_bytes("wc", args[1]) {
        Ok(data) => data,
        Err(code) => return code,
    };
    let text = String::from_utf8_lossy(&data);
    let counts = (text.lines().count(), text.split_whitespace().count());
    line(
        out,
        &alloc::format!("{:4} {:4} {:4} {}", counts.0, counts.1, data.len(), args[1]),
    );
    0
}

/// `grep <pattern> <file>`: numbered matching lines; code 1 if there are none.
pub(super) fn grep(args: [&str; MAX_ARGS], argc: usize, out: &ShellOut) -> i32 {
    if argc < 3 {
        return usage("grep <pattern> <file>");
    }
    let text = match read_text("grep", args[2]) {
        Ok(text) => text,
        Err(code) => return code,
    };
    let mut code = 1;
    for (index, found) in text.lines().enumerate() {
        if found.contains(args[1]) {
            line(out, &alloc::format!("{}: {found}", index + 1));
            code = 0;
        }
    }
    if code != 0 {
        crate::println!("grep: no matches");
    }
    code
}

/// `sort <file>`.
pub(super) fn sort(args: [&str; MAX_ARGS], argc: usize, out: &ShellOut) -> i32 {
    if argc < 2 {
        return usage("sort <file>");
    }
    match read_text("sort", args[1]) {
        Ok(text) => {
            let mut lines: Vec<&str> = text.lines().collect();
            lines.sort_unstable();
            lines.iter().for_each(|l| line(out, l));
            0
        }
        Err(code) => code,
    }
}

/// `uniq <file>`: each run of equal lines once.
pub(super) fn uniq(args: [&str; MAX_ARGS], argc: usize, out: &ShellOut) -> i32 {
    if argc < 2 {
        return usage("uniq <file>");
    }
    match read_text("uniq", args[1]) {
        Ok(text) => {
            let mut lines: Vec<&str> = text.lines().collect();
            lines.dedup();
            lines.iter().for_each(|l| line(out, l));
            0
        }
        Err(code) => code,
    }
}

/// `cut [-d <delim>] [-f <N>] <file>`: one field of each line.
pub(super) fn cut(args: [&str; MAX_ARGS], argc: usize, out: &ShellOut) -> i32 {
    let (mut delimiter, mut field, mut file) = (' ', 1usize, None);
    let mut words = args.iter().take(argc).skip(1);
    while let Some(&word) = words.next() {
        match word {
            "-d" => delimiter = words.next().and_then(|d| d.chars().next()).unwrap_or(' '),
            "-f" => field = words.next().and_then(|n| parse_usize(n)).unwrap_or(1),
            _ if !word.starts_with('-') => file = Some(word),
            _ => {}
        }
    }
    let Some(name) = file else {
        return usage("cut [-d <delim>] [-f <N>] <file>");
    };
    let text = match read_text("cut", name) {
        Ok(text) => text,
        Err(code) => return code,
    };
    let index = field.checked_sub(1);
    for found in text.lines() {
        if let Some(part) = index.and_then(|i| found.split(delimiter).nth(i)) {
            line(out, part);
        }
    }
    0
}

/// `find [path] [-name <pattern>]`; `*` may start or end the pattern.
pub(super) fn find(args: [&str; MAX_ARGS], argc: usize, out: &ShellOut) -> i32 {
    let (mut start, mut pattern) = (String::from(cwd()), None);
    let mut words = args.iter().take(argc).skip(1);
    while let Some(&word) = words.next() {
        if word == "-name" {
            pattern = words.next().copied();
        } else if !word.starts_with('-') {
            start = resolve_path(word);
        }
    }
    if let Err(err) = vfs::list_dir(&start) {
        crate::println!("find: {start}: {err:?}");
        return 1;
    }
    walk(&start, pattern, 0, out);
    0
}

/// Print what matches below `path`.
fn walk(path: &str, pattern: Option<&str>, depth: usize, out: &ShellOut) {
    if depth > MAX_FIND_DEPTH {
        return;
    }
    let Ok(entries) = vfs::list_dir(path) else {
        return;
    };
    let base = path.trim_end_matches('/');
    for entry in &entries {
        let full = alloc::format!("{base}/{}", entry.name_str());
        if pattern.is_none_or(|p| name_matches(entry.name_str(), p)) {
            line(out, &full);
        }
        if entry.is_dir {
            walk(&full, pattern, depth + 1, out);
        }
    }
}

/// Whether a file name fits a `find -name` pattern.
fn name_matches(name: &str, pattern: &str) -> bool {
    if let Some(suffix) = pattern.strip_prefix('*') {
        name.ends_with(suffix)
    } else if let Some(prefix) = pattern.strip_suffix('*') {
        name.starts_with(prefix)
    } else {
        name == pattern
    }
}

/// `df`.
pub(super) fn df(out: &ShellOut) -> i32 {
    line(out, "Filesystem     Size   Used   Free  Use%  Mount");
    line(out, "LobsterVFS     16M    ???    ???   ??%  /");
    line(out, "(In-memory VFS - physical space not tracked)");
    0
}

/// `uname`.
pub(super) fn uname(out: &ShellOut) -> i32 {
    line(out, "LobsterOS aarch64 BCM2712 rpi5b");
    line(out, "Kernel: v0.2.0");
    line(out, "Architecture: aarch64");
    line(out, "Hardware: Raspberry Pi 5 (BCM2712)");
    line(out, "CPU: Cortex-A72 @ 2.0GHz x4");
    0
}

/// `date`: the wall clock, or the uptime while the time is unknown.
pub(super) fn date(out: &ShellOut) -> i32 {
    let uptime_ms = crate::arch::timer::Timer::uptime_ms();
    if let Some(now) = crate::clock::local_at(uptime_ms) {
        line(
            out,
            &alloc::format!(
                "{} {} {:2} {:02}:{:02}:{:02} {}",
                now.weekday_name(),
                now.month_name(),
                now.day,
                now.hour,
                now.minute,
                now.second,
                now.year
            ),
        );
        return 0;
    }
    let seconds = uptime_ms / 1000;
    let minutes = seconds / 60;
    let hours = minutes / 60;
    line(
        out,
        &alloc::format!(
            "Uptime: {}d {}h {}m {}s (no RTC - timer-based)",
            hours / 24,
            hours % 24,
            minutes % 60,
            seconds % 60
        ),
    );
    0
}
