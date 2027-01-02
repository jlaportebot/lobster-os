//! Commands that change files or the working directory. Each takes every
//! operand it is given: a glob must not be cut down to its first match.

use crate::vfs::api as vfs;
use crate::shell::prelude::*;

const fn entry(names: &'static [&'static str], run: fn(&Ctx) -> i32) -> Builtin {
    Builtin {
        names,
        run,
        io: Io::Writes,
    }
}

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    entry(&["cd"], cd),
    entry(&["pwd"], pwd),
    entry(&["mkdir"], |ctx| each(ctx, "mkdir <dir>...", make_dir)),
    entry(&["rm"], |ctx| each(ctx, "rm <path>...", remove)),
    entry(&["touch"], |ctx| each(ctx, "touch <file>...", touch)),
    entry(&["cp"], |ctx| transfer(ctx, "cp <src>... <dst>", copy)),
    entry(&["mv"], |ctx| transfer(ctx, "mv <src>... <dst>", rename)),
    entry(&["true"], |_| 0),
    entry(&["false"], |_| 1),
];

/// Do `op` to every operand; the status is 1 if any failed.
fn each(ctx: &Ctx, usage: &str, op: fn(&str) -> Result<(), String>) -> i32 {
    let name = ctx.args[0];
    if ctx.args.len() < 2 {
        ctx.out.err(&alloc::format!("Usage: {usage}"));
        return 1;
    }
    let mut status = 0;
    for operand in &ctx.args[1..] {
        let path = resolve_path(operand);
        if let Err(why) = op(&path) {
            ctx.out.err(&alloc::format!("{name}: {path}: {why}"));
            status = 1;
        }
    }
    status
}

/// `cp` and `mv`: one source to a name, or any number into a directory.
fn transfer(ctx: &Ctx, usage: &str, op: fn(&str, &str) -> Result<(), String>) -> i32 {
    let name = ctx.args[0];
    let [_, sources @ .., last] = ctx.args else {
        ctx.out.err(&alloc::format!("Usage: {usage}"));
        return 1;
    };
    let target = resolve_path(last);
    let is_dir = vfs::list_dir(&target).is_ok();
    if sources.is_empty() || (sources.len() > 1 && !is_dir) {
        ctx.out.err(&alloc::format!("Usage: {usage}"));
        return 1;
    }
    let mut status = 0;
    for source in sources {
        let from = resolve_path(source);
        let to = match from.rsplit('/').next() {
            Some(base) if is_dir => normalize_path(&alloc::format!("{target}/{base}")),
            _ => target.clone(),
        };
        if let Err(why) = op(&from, &to) {
            ctx.out
                .err(&alloc::format!("{name}: {from} -> {to}: {why}"));
            status = 1;
        }
    }
    status
}

fn make_dir(path: &str) -> Result<(), String> {
    vfs::create_dir(path)
        .map(|_| ())
        .map_err(|e| alloc::format!("error {e}"))
}

fn remove(path: &str) -> Result<(), String> {
    vfs::remove(path)
        .map(|_| ())
        .map_err(|e| alloc::format!("error {e}"))
}

fn touch(path: &str) -> Result<(), String> {
    let why = |e| alloc::format!("error {e:?}");
    let fd = vfs::open(path, vfs::O_WRONLY | vfs::O_CREAT).map_err(why)?;
    vfs::close(fd).map_err(why)
}

fn copy(from: &str, to: &str) -> Result<(), String> {
    let why = |e| alloc::format!("error {e:?}");
    // Truncating the destination would empty the source.
    if from == to {
        return Err("source and destination are the same file".into());
    }
    let data = vfs::read_file(from).map_err(why)?;
    let fd = vfs::open(to, vfs::O_WRONLY | vfs::O_CREAT | vfs::O_TRUNC).map_err(why)?;
    let written = vfs::write(fd, &data).map_err(why);
    vfs::close(fd).map_err(why)?;
    written.map(|_| ())
}

fn rename(from: &str, to: &str) -> Result<(), String> {
    vfs::rename(from, to)
        .map(|_| ())
        .map_err(|e| alloc::format!("error {e}"))
}

fn cd(ctx: &Ctx) -> i32 {
    let target = match ctx.args.get(1) {
        Some(dir) => resolve_path(dir),
        None => crate::users::home_path(),
    };
    let why = match vfs::list_dir(&target) {
        Ok(_) if set_cwd(&target) => return 0,
        Ok(_) => {
            let len = target.len();
            alloc::format!("path too long ({len} bytes, limit {MAX_CWD_LEN})")
        }
        Err(_) => alloc::format!("{target}: No such directory"),
    };
    ctx.out.err(&alloc::format!("cd: {why}"));
    1
}

fn pwd(ctx: &Ctx) -> i32 {
    ctx.out.puts(cwd());
    ctx.out.puts("\r\n");
    0
}
