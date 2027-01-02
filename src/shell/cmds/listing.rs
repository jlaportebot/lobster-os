//! Commands that list what there is: files, disks, the system.

use crate::shell::prelude::*;
use crate::vfs::api::{self as vfs, DirEntry};

const fn entry(names: &'static [&'static str], run: fn(&Ctx) -> i32) -> Builtin {
    Builtin {
        names,
        run,
        io: Io::Writes,
    }
}

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    entry(&["ls"], |ctx| ls(ctx.args, ctx.args.len(), ctx.out)),
    entry(&["find"], |ctx| find(ctx.args, ctx.args.len(), ctx.out)),
    entry(&["df"], |ctx| df(ctx.out)),
    entry(&["uname"], |ctx| uname(ctx.out)),
    entry(&["date"], |ctx| date(ctx.out)),
];

/// Directory levels `find` walks down.
const MAX_FIND_DEPTH: usize = 8;
/// Width at which the short `ls` listing starts a new row.
const LS_ROW_WIDTH: usize = 60;

/// `ls [-la] [path...]`.
fn ls(args: &[&str], argc: usize, out: &ShellOut) -> i32 {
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
                out.err(&alloc::format!("ls: {path}: {err:?}"));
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

/// `find [path] [-name <pattern>]`; `*` may start or end the pattern.
fn find(args: &[&str], argc: usize, out: &ShellOut) -> i32 {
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
        out.err(&alloc::format!("find: {start}: {err:?}"));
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
fn df(out: &ShellOut) -> i32 {
    line(out, "Filesystem     Size   Used   Free  Use%  Mount");
    line(out, "LobsterVFS     16M    ???    ???   ??%  /");
    line(out, "(In-memory VFS - physical space not tracked)");
    0
}

/// `uname`.
fn uname(out: &ShellOut) -> i32 {
    line(out, "LobsterOS aarch64 BCM2712 rpi5b");
    line(out, "Kernel: v0.2.0");
    line(out, "Architecture: aarch64");
    line(out, "Hardware: Raspberry Pi 5 (BCM2712)");
    line(out, "CPU: Cortex-A72 @ 2.0GHz x4");
    0
}

/// `date`: the wall clock, or the uptime while the time is unknown.
fn date(out: &ShellOut) -> i32 {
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

/// Print one line to `out`.
fn line(out: &ShellOut, text: &str) {
    out.write_bytes(text.as_bytes());
    out.write_bytes(b"\n");
}
