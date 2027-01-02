//! Shell commands: text.

use crate::shell::prelude::*;

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    Builtin {
        names: &["echo"],
        run: |ctx| cmd_echo(ctx.args, ctx.out),
        io: Io::Writes,
    },
    Builtin {
        names: &["tr"],
        run: bi_tr,
        io: Io::Console,
    },
    Builtin {
        names: &["seq"],
        run: bi_seq,
        io: Io::Console,
    },
    Builtin {
        names: &["yes"],
        run: bi_yes,
        io: Io::Console,
    },
];

/// tr — translate characters (simplified: maps set1 to set2 char-by-char)
pub(in crate::shell) fn cmd_tr(args: &[&str], argc: usize) -> i32 {
    if argc < 3 {
        Uart10::puts("Usage: tr <set1> <set2> <file>\r\n");
        Uart10::puts("  Replaces each char in set1 with corresponding char in set2\r\n");
        return 1;
    }
    let set1 = args[1];
    let set2 = args[2];
    let path = resolve_path(args[3]);

    let data = match crate::vfs::api::read_file(&path) {
        Ok(d) => d,
        Err(e) => {
            crate::println!("tr: {}: {:?}", path, e);
            return 1;
        }
    };

    let content = core::str::from_utf8(&data).unwrap_or("");
    let s1: alloc::vec::Vec<char> = set1.chars().collect();
    let s2: alloc::vec::Vec<char> = set2.chars().collect();
    let result: alloc::string::String = content
        .chars()
        .map(|c| {
            for (i, &sc) in s1.iter().enumerate() {
                if c == sc && i < s2.len() {
                    return s2[i];
                }
            }
            c
        })
        .collect();
    crate::println!("{}", result);
    0
}

/// seq — print a sequence of numbers
pub(in crate::shell) fn cmd_seq(args: &[&str], argc: usize) -> i32 {
    let (start, end) = match argc {
        2 => (1, args[1].parse::<i64>().unwrap_or(0)),
        3 => {
            let s = args[1].parse::<i64>().unwrap_or(0);
            let e = args[2].parse::<i64>().unwrap_or(0);
            (s, e)
        }
        _ => {
            Uart10::puts("Usage: seq <n>  or  seq <start> <end>\r\n");
            return 1;
        }
    };

    // Fast path: convert numbers into a 2KB batch buffer flushed through the
    // bulk-serial window (when present) — one MMIO write per 2048 bytes
    // instead of one MMIO write per byte via the PL011.
    let mut num = [0u8; 24];
    let mut batch = [0u8; 2048];
    let mut batch_len = 0usize;

    let emit_into = |n: i64, num: &mut [u8; 24], batch: &mut [u8; 2048], blen: &mut usize| {
        let mut pos = num.len();
        let mut v = n.unsigned_abs();
        if v == 0 {
            pos -= 1;
            num[pos] = b'0';
        }
        while v > 0 {
            pos -= 1;
            num[pos] = b'0' + (v % 10) as u8;
            v /= 10;
        }
        if n < 0 {
            pos -= 1;
            num[pos] = b'-';
        }
        let digits = &num[pos..];
        if *blen + digits.len() + 2 > batch.len() {
            Uart10::puts_bytes(&batch[..*blen]);
            *blen = 0;
        }
        batch[*blen..*blen + digits.len()].copy_from_slice(digits);
        *blen += digits.len();
        batch[*blen] = b'\r';
        batch[*blen + 1] = b'\n';
        *blen += 2;
    };

    if start <= end {
        for n in start..=end {
            emit_into(n, &mut num, &mut batch, &mut batch_len);
        }
    } else {
        for n in (end..=start).rev() {
            emit_into(n, &mut num, &mut batch, &mut batch_len);
        }
    }
    if batch_len > 0 {
        Uart10::puts_bytes(&batch[..batch_len]);
    }
    0
}

/// yes — repeat a string forever (or until interrupted)
pub(in crate::shell) fn cmd_yes(args: &[&str], argc: usize) -> i32 {
    let text = if argc >= 2 { args[1] } else { "y" };
    for _ in 0..100 {
        crate::println!("{}", text);
    }
    Uart10::puts("(yes: stopped at 100 lines for safety)\r\n");
    0
}

fn bi_tr(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_tr(args, argc)
}

fn bi_seq(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_seq(args, argc)
}

fn bi_yes(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_yes(args, argc)
}

/// `echo [-n] [word...]`.
pub(in crate::shell) fn cmd_echo(args: &[&str], out: &ShellOut) -> i32 {
    let is_bare = args.get(1) == Some(&"-n");
    let first = if is_bare { 2 } else { 1 };
    out.puts(&args.get(first..).unwrap_or_default().join(" "));
    if !is_bare {
        out.write_bytes(b"\n");
    }
    0
}
