//! Commands that work on a file or on their input (a pipe or `<`).

use crate::vfs::api as vfs;
use crate::shell::prelude::*;

/// Lines `head` and `tail` show without `-n`.
const DEFAULT_LINES: usize = 10;

const fn entry(names: &'static [&'static str], run: fn(&Ctx) -> i32) -> Builtin {
    Builtin {
        names,
        run,
        io: Io::Filters,
    }
}

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    entry(&["cat"], cat),
    entry(&["head"], head),
    entry(&["tail"], tail),
    entry(&["wc"], wc),
    entry(&["grep"], grep),
    entry(&["sort"], sort),
    entry(&["uniq"], uniq),
    entry(&["cut"], cut),
    entry(&["tee"], tee),
];

/// Say how a command is used; returns its exit status.
fn usage(ctx: &Ctx, text: &str) -> i32 {
    ctx.out.err(&alloc::format!("Usage: {text}"));
    1
}

/// The bytes of the named file, else of the input. The status is that of the
/// failure, after saying why.
fn input(ctx: &Ctx, name: Option<&str>, how: &str) -> Result<Vec<u8>, i32> {
    let command = ctx.args[0];
    let Some(name) = name else {
        return match ctx.stdin {
            Some(data) => Ok(data.to_vec()),
            None => Err(usage(ctx, how)),
        };
    };
    let path = resolve_path(name);
    vfs::read_file(&path).map_err(|err| {
        ctx.out.err(&alloc::format!("{command}: {path}: {err:?}"));
        1
    })
}

/// Like [`input`] for commands that work on lines of text.
fn text(ctx: &Ctx, name: Option<&str>, how: &str) -> Result<String, i32> {
    String::from_utf8(input(ctx, name, how)?).map_err(|_| {
        let command = ctx.args[0];
        ctx.out.err(&alloc::format!("{command}: not text"));
        1
    })
}

/// Print one line.
fn line(ctx: &Ctx, text: &str) {
    ctx.out.write_bytes(text.as_bytes());
    ctx.out.write_bytes(b"\n");
}

/// `cat [file...]`: the files, byte for byte.
fn cat(ctx: &Ctx) -> i32 {
    let names = &ctx.args[1..];
    let sources: Vec<Option<&str>> = match names {
        [] => alloc::vec![None],
        _ => names.iter().map(|name| Some(*name)).collect(),
    };
    let mut status = 0;
    let mut last = None;
    for name in sources {
        match input(ctx, name, "cat <file>...") {
            Ok(data) => {
                ctx.out.write_bytes(&data);
                last = data.last().copied().or(last);
            }
            Err(code) => status = code,
        }
    }
    // Keep the prompt on a line of its own.
    if ctx.out.is_console() && last.is_some_and(|last| last != b'\n') {
        ctx.out.write_bytes(b"\r\n");
    }
    status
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

fn head(ctx: &Ctx) -> i32 {
    let (count, name) = count_and_file(ctx.args);
    match text(ctx, name, "head [-n N] <file>") {
        Ok(text) => {
            text.lines().take(count).for_each(|l| line(ctx, l));
            0
        }
        Err(code) => code,
    }
}

fn tail(ctx: &Ctx) -> i32 {
    let (count, name) = count_and_file(ctx.args);
    match text(ctx, name, "tail [-n N] <file>") {
        Ok(text) => {
            let skipped = text.lines().count().saturating_sub(count);
            text.lines().skip(skipped).for_each(|l| line(ctx, l));
            0
        }
        Err(code) => code,
    }
}

/// `wc [-l|-w|-c] [file]`: lines, words and bytes.
fn wc(ctx: &Ctx) -> i32 {
    let flags: Vec<&str> = ctx.args[1..]
        .iter()
        .copied()
        .filter(|a| a.starts_with('-'))
        .collect();
    let name = ctx.args[1..].iter().copied().find(|a| !a.starts_with('-'));
    let data = match input(ctx, name, "wc [-l|-w|-c] <file>") {
        Ok(data) => data,
        Err(code) => return code,
    };
    let text = String::from_utf8_lossy(&data);
    let newlines = data.iter().filter(|&&b| b == b'\n').count();
    let counts = [newlines, text.split_whitespace().count(), data.len()];
    let shown: Vec<String> = ["-l", "-w", "-c"]
        .iter()
        .zip(counts)
        .filter(|(flag, _)| flags.is_empty() || flags.contains(flag))
        .map(|(_, count)| alloc::format!("{count:4}"))
        .collect();
    let suffix = name.map_or(String::new(), |name| alloc::format!(" {name}"));
    line(ctx, &alloc::format!("{}{suffix}", shown.join(" ")));
    0
}

/// `grep <pattern> [file]`: numbered matching lines; status 1 if there are
/// none. From a pipe the lines are not numbered.
fn grep(ctx: &Ctx) -> i32 {
    let how = "grep <pattern> <file>";
    let Some(&pattern) = ctx.args.get(1) else {
        return usage(ctx, how);
    };
    let name = ctx.args.get(2).copied();
    let text = match text(ctx, name, how) {
        Ok(text) => text,
        Err(code) => return code,
    };
    let mut code = 1;
    for (index, found) in text.lines().enumerate() {
        if found.contains(pattern) {
            match name {
                Some(_) => line(ctx, &alloc::format!("{}: {found}", index + 1)),
                None => line(ctx, found),
            }
            code = 0;
        }
    }
    code
}

fn sort(ctx: &Ctx) -> i32 {
    match text(ctx, ctx.args.get(1).copied(), "sort <file>") {
        Ok(text) => {
            let mut lines: Vec<&str> = text.lines().collect();
            lines.sort_unstable();
            lines.iter().for_each(|l| line(ctx, l));
            0
        }
        Err(code) => code,
    }
}

/// `uniq [file]`: each run of equal lines once.
fn uniq(ctx: &Ctx) -> i32 {
    match text(ctx, ctx.args.get(1).copied(), "uniq <file>") {
        Ok(text) => {
            let mut lines: Vec<&str> = text.lines().collect();
            lines.dedup();
            lines.iter().for_each(|l| line(ctx, l));
            0
        }
        Err(code) => code,
    }
}

/// `cut [-d <delim>] [-f <N>] [file]`: one field of each line.
fn cut(ctx: &Ctx) -> i32 {
    let how = "cut [-d <delim>] [-f <N>] <file>";
    let (mut delimiter, mut field, mut file) = (' ', 1usize, None);
    let mut words = ctx.args.iter().skip(1);
    while let Some(&word) = words.next() {
        match word {
            "-d" => delimiter = words.next().and_then(|d| d.chars().next()).unwrap_or(' '),
            "-f" => field = words.next().and_then(|n| parse_usize(n)).unwrap_or(1),
            _ if !word.starts_with('-') => file = Some(word),
            _ => {}
        }
    }
    let text = match text(ctx, file, how) {
        Ok(text) => text,
        Err(code) => return code,
    };
    let index = field.checked_sub(1);
    for found in text.lines() {
        if let Some(part) = index.and_then(|i| found.split(delimiter).nth(i)) {
            line(ctx, part);
        }
    }
    0
}

/// `tee <file>...`: pass the input on and write it to the files. Without a
/// pipe, one line is read from the serial console.
fn tee(ctx: &Ctx) -> i32 {
    if ctx.args.len() < 2 {
        return usage(ctx, "tee <file>");
    }
    let mut typed = [0u8; MAX_CMD_LEN];
    let data = match ctx.stdin {
        Some(data) => data,
        None => match read_line_blocking(&mut typed) {
            Some(len) => &typed[..len],
            None => return 1,
        },
    };
    ctx.out.write_bytes(data);
    let mut status = 0;
    for name in &ctx.args[1..] {
        let path = resolve_path(name);
        if let Err(err) = vfs::write_file(&path, data) {
            ctx.out.err(&alloc::format!("tee: {path}: {err:?}"));
            status = 1;
        }
    }
    status
}
