//! Shell commands: files.

use crate::shell::prelude::*;

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    Builtin {
        names: &["share"],
        run: bi_share,
        io: Io::Console,
    },
    Builtin {
        names: &["home"],
        run: bi_home,
        io: Io::Console,
    },
    Builtin {
        names: &["chmod"],
        run: bi_chmod,
        io: Io::Console,
    },
    Builtin {
        names: &["chown"],
        run: bi_chown,
        io: Io::Console,
    },
    Builtin {
        names: &["du"],
        run: bi_du,
        io: Io::Console,
    },
    Builtin {
        names: &["which"],
        run: bi_which,
        io: Io::Console,
    },
    Builtin {
        names: &["stat"],
        run: bi_stat,
        io: Io::Console,
    },
    Builtin {
        names: &["file"],
        run: bi_file,
        io: Io::Console,
    },
    Builtin {
        names: &["ln"],
        run: bi_ln,
        io: Io::Console,
    },
    Builtin {
        names: &["basename"],
        run: bi_basename,
        io: Io::Console,
    },
    Builtin {
        names: &["dirname"],
        run: bi_dirname,
        io: Io::Console,
    },
];

pub(in crate::shell) fn cmd_home() -> i32 {
    set_cwd(&crate::users::home_path());
    crate::println!("{}", cwd());
    0
}

pub(in crate::shell) fn cmd_chmod(args: &[&str], argc: usize) -> i32 {
    if argc < 3 {
        Uart10::puts("Usage: chmod <mode> <path>\r\n");
        return 1;
    }
    let mode = match parse_u32(args[1]) {
        Some(m) => m,
        None => {
            Uart10::puts("chmod: invalid mode\r\n");
            return 1;
        }
    };
    let full_path = resolve_path(args[2]);
    match crate::vfs::api::chmod(&full_path, mode) {
        Ok(_) => 0,
        Err(e) => {
            crate::println!("chmod: {}: error {}", full_path, e);
            1
        }
    }
}

pub(in crate::shell) fn cmd_chown(args: &[&str], argc: usize) -> i32 {
    if argc < 3 {
        Uart10::puts("Usage: chown <uid:gid> <path>\r\n");
        return 1;
    }
    let spec = args[1];
    let uid: u32;
    let gid: u32;
    if let Some(colon_pos) = spec.find(':') {
        uid = parse_u32(&spec[..colon_pos]).unwrap_or(0);
        gid = parse_u32(&spec[colon_pos + 1..]).unwrap_or(0);
    } else {
        uid = parse_u32(spec).unwrap_or(0);
        gid = 0;
    }
    let full_path = resolve_path(args[2]);
    match crate::vfs::api::chown(&full_path, uid, gid) {
        Ok(_) => 0,
        Err(e) => {
            crate::println!("chown: {}: error {}", full_path, e);
            1
        }
    }
}

/// du - estimate file space usage (returns file sizes in this simple VFS)
pub(in crate::shell) fn cmd_du(args: &[&str], argc: usize) -> i32 {
    let path = if argc >= 2 {
        resolve_path(args[1])
    } else {
        alloc::string::String::from(cwd())
    };
    match crate::vfs::api::list_dir(&path) {
        Ok(entries) => {
            let mut total: u64 = 0;
            for entry in &entries {
                crate::println!("{:8}  {}/{}", entry.size, path, entry.name_str());
                total += entry.size;
            }
            crate::println!("{:8}  {} (total)", total, path);
            0
        }
        Err(e) => {
            crate::println!("du: {}: error {:?}", path, e);
            1
        }
    }
}

/// which - locate a command
pub(in crate::shell) fn cmd_which(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: which <command>\r\n");
        return 1;
    }
    // All commands are built-in shell commands
    let builtin = [
        "help", "clear", "cursor", "uptime", "frames", "aspace", "vmmap", "mem", "ps", "kill",
        "echo", "version", "cpu", "timer", "login", "su", "sudo", "passwd", "useradd", "userdel",
        "groupadd", "groupdel", "id", "whoami", "yield", "test", "set", "export", "unset", "env",
        "printenv", "history", "cat", "ls", "cd", "home", "pwd", "mkdir", "rm", "mv", "chmod",
        "chown", "touch", "cp", "head", "tail", "wc", "du", "df", "free", "which", "uname", "date",
        "find", "run", "svc", "runlevel", "reboot", "halt", "curl", "wget", "pkg", "gh", "vi",
        "edit", "ed", "nano", "grep", "sort", "cut", "tr", "uniq", "seq", "yes", "tee", "stat",
        "file", "ln", "basename", "dirname", "sleep", "man", "who", "userlist",
    ];
    if builtin.contains(&args[1]) {
        crate::println!("{}: shell built-in command", args[1]);
        0
    } else {
        crate::println!("{}: not found", args[1]);
        1
    }
}

/// stat — show file statistics
pub(in crate::shell) fn cmd_stat(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: stat <path>\r\n");
        return 1;
    }
    let path = resolve_path(args[1]);
    match crate::vfs::api::stat(&path) {
        Some(meta) => {
            crate::println!("  File: {}", path);
            let type_str = match meta.file_type {
                crate::vfs::api::FileType::RegularFile => "regular file",
                crate::vfs::api::FileType::Directory => "directory",
                crate::vfs::api::FileType::Symlink => "symlink",
                crate::vfs::api::FileType::Device => "device",
            };
            crate::println!("  Type: {}", type_str);
            crate::println!("  Size: {} bytes", meta.size);
            crate::println!("  Inode: {}", meta.inode_id);
            crate::println!("  Perm: {:#o}", meta.permissions);
            crate::println!("  UID: {}  GID: {}", meta.uid, meta.gid);
            0
        }
        None => {
            crate::println!("stat: {}: not found", path);
            1
        }
    }
}

/// file — show file type
pub(in crate::shell) fn cmd_file(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: file <path>\r\n");
        return 1;
    }
    let path = resolve_path(args[1]);

    match crate::vfs::api::read_file(&path) {
        Ok(data) => {
            // Check magic bytes
            let ftype = if data.len() >= 4 {
                let magic = &data[..4];
                if magic == b"\x7fELF" {
                    "ELF executable (AArch64)"
                } else if &data[..2] == b"#!" {
                    "script"
                } else if data.starts_with(b"<") {
                    "XML/HTML"
                } else if data.starts_with(b"{") || data.starts_with(b"[") {
                    "JSON"
                } else if data
                    .iter()
                    .all(|&b| b.is_ascii() || b == b'\n' || b == b'\r' || b == b'\t')
                {
                    "ASCII text"
                } else {
                    "binary data"
                }
            } else if data.is_empty() {
                "empty"
            } else {
                "ASCII text"
            };
            crate::println!("{}: {} ({} bytes)", path, ftype, data.len());
        }
        Err(_) => {
            // Check if it's a directory
            match crate::vfs::api::list_dir(&path) {
                Ok(_) => crate::println!("{}: directory", path),
                Err(_) => crate::println!("{}: not found", path),
            }
        }
    }
    0
}

/// ln — create a link (simplified: copies file to new name)
pub(in crate::shell) fn cmd_ln(args: &[&str], argc: usize) -> i32 {
    if argc < 3 {
        Uart10::puts("Usage: ln <source> <target>\r\n");
        return 1;
    }
    let src = resolve_path(args[1]);
    let dst = resolve_path(args[2]);

    match crate::vfs::api::read_file(&src) {
        Ok(data) => {
            match crate::vfs::api::write_file(&dst, &data) {
                Ok(n) => crate::println!("ln: linked {} -> {} ({} bytes)", src, dst, n),
                Err(e) => crate::println!("ln: {:?}", e),
            }
            0
        }
        Err(e) => {
            crate::println!("ln: {}: {:?}", src, e);
            1
        }
    }
}

/// basename — strip directory and suffix from path
pub(in crate::shell) fn cmd_basename(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: basename <path> [suffix]\r\n");
        return 1;
    }
    let path = args[1];
    let suffix = if argc >= 3 { Some(args[2]) } else { None };
    let name = path.rsplit('/').next().unwrap_or(path);
    let result = match suffix {
        Some(s) => name.strip_suffix(s).unwrap_or(name),
        None => name,
    };
    crate::println!("{}", result);
    0
}

/// dirname — strip filename from path, leaving directory
pub(in crate::shell) fn cmd_dirname(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: dirname <path>\r\n");
        return 1;
    }
    let path = args[1];
    match path.rfind('/') {
        Some(0) => crate::println!("/"),
        Some(i) => crate::println!("{}", &path[..i]),
        None => crate::println!("."),
    }
    0
}

fn bi_share(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;
    match if argc >= 2 { Some(args[1]) } else { None } {
        None => {
            if crate::drivers::lobster_share::detect() {
                out.puts("share: device present (host LBST_SHARE)\r\n");
                let mut n = 0;
                let _ = crate::drivers::lobster_share::list_dir("", |name| {
                    out.puts(&alloc::format!("  {}\r\n", name));
                    n += 1;
                });
                out.puts(&alloc::format!("share: {} entries\r\n", n));
            } else {
                out.puts("share: device absent\r\n");
            }
            0
        }
        Some("cat") if argc >= 3 => {
            let name = args[2];
            match crate::drivers::lobster_share::read_file(name) {
                Some(data) => {
                    if let Ok(s) = core::str::from_utf8(&data) {
                        out.puts(&alloc::format!("{}\r\n", s.trim_end()));
                    } else {
                        out.puts(&alloc::format!(
                            "share: {} is binary ({} bytes)\r\n",
                            name,
                            data.len()
                        ));
                    }
                    0
                }
                None => {
                    out.puts(&alloc::format!("share: not found: {}\r\n", name));
                    0
                }
            }
        }
        Some("cp") if argc >= 4 => {
            let (from, to) = (args[2], args[3]);
            match crate::drivers::lobster_share::read_file(from) {
                Some(data) => {
                    use crate::vfs::api as vfs;
                    let fd = match vfs::open(to, vfs::O_WRONLY | vfs::O_CREAT | vfs::O_TRUNC) {
                        Ok(fd) => fd,
                        Err(e) => {
                            out.puts(&alloc::format!("share: cannot create {}: {:?}\r\n", to, e));
                            return 0;
                        }
                    };
                    let _ = vfs::write(fd, &data);
                    let _ = vfs::close(fd);
                    out.puts(&alloc::format!(
                        "share: {} -> {} ({} bytes)\r\n",
                        from,
                        to,
                        data.len()
                    ));
                    0
                }
                None => {
                    out.puts(&alloc::format!("share: not found: {}\r\n", from));
                    0
                }
            }
        }
        Some(other) => {
            out.puts(&alloc::format!("share: unknown subcommand '{}'\r\n", other));
            0
        }
    }
}

fn bi_home(_ctx: &Ctx) -> i32 {
    cmd_home()
}

fn bi_chmod(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_chmod(args, argc)
}

fn bi_chown(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_chown(args, argc)
}

fn bi_du(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_du(args, argc)
}

fn bi_which(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_which(args, argc)
}

fn bi_stat(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_stat(args, argc)
}

fn bi_file(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_file(args, argc)
}

fn bi_ln(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_ln(args, argc)
}

fn bi_basename(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_basename(args, argc)
}

fn bi_dirname(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_dirname(args, argc)
}
