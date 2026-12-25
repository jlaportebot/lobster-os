//! Shell commands: dev.

use crate::shell::prelude::*;

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    Builtin {
        names: &["cc"],
        run: bi_cc,
        io: Io::Console,
    },
    Builtin {
        names: &["vi", "ed", "nano", "code"],
        run: bi_vi,
        io: Io::Console,
    },
];

/// Read `path` into the line editor and list it. `None`, with the reason
/// printed, when the file exists but cannot be edited.
pub(in crate::shell) fn load_editor_buffer(cmd: &str, path: &str) -> Option<alloc::vec::Vec<u8>> {
    let data = match crate::apps::load::read_for_edit(path) {
        Ok(data) => data.unwrap_or_default(),
        Err(err) => {
            crate::println!("{}: cannot edit {}: {}", cmd, path, err);
            return None;
        }
    };
    if data.is_empty() {
        Uart10::puts(&alloc::format!("New file: {}\r\n", path));
        return Some(data);
    }
    Uart10::puts(&alloc::format!(
        "Editing {} ({} bytes)\r\n",
        path,
        data.len()
    ));
    let content = core::str::from_utf8(&data).unwrap_or("");
    for (i, line) in content.lines().enumerate() {
        crate::println!("  {:>3}  {}", i + 1, line);
    }
    Some(data)
}

/// Usage: vi <file>    — opens file for editing
/// In editor mode, each line typed is appended to the buffer.
/// Commands: . = save & quit, :w = save, :q = quit, :wq = save & quit
///           :l = list contents, :d <N> = delete line N, :i <N> = insert before line N
pub(in crate::shell) fn cmd_editor(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: vi <file>\r\n");
        Uart10::puts("  Line-based editor. Commands:\r\n");
        Uart10::puts("    .         Save and quit\r\n");
        Uart10::puts("    :w        Save\r\n");
        Uart10::puts("    :q        Quit without save\r\n");
        Uart10::puts("    :wq       Save and quit\r\n");
        Uart10::puts("    :l        List all lines\r\n");
        Uart10::puts("    :d <N>    Delete line N\r\n");
        Uart10::puts("    :i <N>    Insert before line N (end with .)\r\n");
        Uart10::puts("    <text>    Append line to buffer\r\n");
        return 1;
    }

    let path = resolve_path(args[1]);

    let Some(mut buffer) = load_editor_buffer(args[0], &path) else {
        return 1;
    };

    Uart10::puts("Editor mode. Type lines to append. '.' to save & quit, ':q' to quit.\r\n");
    Uart10::puts("> ");

    loop {
        let mut line_buf = [0u8; 512];
        let Some(len) = read_line_blocking(&mut line_buf) else {
            return 1;
        };
        let line = core::str::from_utf8(&line_buf[..len]).unwrap_or("");

        match line.trim() {
            "." | ":wq" => {
                // Save and quit
                match crate::fs::vfs::write_file(&path, &buffer) {
                    Ok(n) => crate::println!("Saved {} bytes to {}", n, path),
                    Err(e) => crate::println!("Error saving: {:?}", e),
                }
                Uart10::puts("\r\n");
                return 0;
            }
            ":w" => match crate::fs::vfs::write_file(&path, &buffer) {
                Ok(n) => crate::println!("Saved {} bytes to {}", n, path),
                Err(e) => crate::println!("Error saving: {:?}", e),
            },
            ":q" => {
                Uart10::puts("\r\n");
                return 0;
            }
            ":l" => {
                let content = core::str::from_utf8(&buffer).unwrap_or("");
                for (i, l) in content.lines().enumerate() {
                    crate::println!("  {:>3}  {}", i + 1, l);
                }
            }
            s if s.starts_with(":d ") => {
                if let Ok(n) = s[3..].trim().parse::<usize>() {
                    let content = core::str::from_utf8(&buffer).unwrap_or("");
                    let lines: alloc::vec::Vec<&str> = content.lines().collect();
                    if n > 0 && n <= lines.len() {
                        let mut new_buf = alloc::vec::Vec::new();
                        for (i, l) in lines.iter().enumerate() {
                            if i + 1 != n {
                                new_buf.extend_from_slice(l.as_bytes());
                                new_buf.push(b'\n');
                            }
                        }
                        buffer = new_buf;
                        crate::println!("Deleted line {}", n);
                    } else {
                        Uart10::puts("Invalid line number\r\n");
                    }
                }
            }
            s if s.starts_with(":i ") => {
                if let Ok(n) = s[3..].trim().parse::<usize>() {
                    // Read lines to insert
                    Uart10::puts("Inserting (end with .):\r\n");
                    let mut insert_lines: alloc::vec::Vec<alloc::string::String> =
                        alloc::vec::Vec::new();
                    loop {
                        Uart10::puts(">> ");
                        let mut ibuf = [0u8; 512];
                        let Some(ilen) = read_line_blocking(&mut ibuf) else {
                            return 1;
                        };
                        let iline = core::str::from_utf8(&ibuf[..ilen]).unwrap_or("");
                        if iline.trim() == "." {
                            break;
                        }
                        insert_lines.push(alloc::string::String::from(iline));
                    }
                    // Rebuild buffer with inserted lines
                    let content = core::str::from_utf8(&buffer).unwrap_or("");
                    let lines: alloc::vec::Vec<&str> = content.lines().collect();
                    let mut new_buf = alloc::vec::Vec::new();
                    for (i, l) in lines.iter().enumerate() {
                        if i + 1 == n {
                            for il in &insert_lines {
                                new_buf.extend_from_slice(il.as_bytes());
                                new_buf.push(b'\n');
                            }
                        }
                        new_buf.extend_from_slice(l.as_bytes());
                        new_buf.push(b'\n');
                    }
                    if n > lines.len() {
                        for il in &insert_lines {
                            new_buf.extend_from_slice(il.as_bytes());
                            new_buf.push(b'\n');
                        }
                    }
                    buffer = new_buf;
                    crate::println!("Inserted {} lines at {}", insert_lines.len(), n);
                }
            }
            _ => {
                // Append line to buffer
                buffer.extend_from_slice(line.as_bytes());
                buffer.push(b'\n');
            }
        }
        Uart10::puts("> ");
    }
}

/// cc — Compile C source to ELF using lobster-net compile proxy
/// Usage: cc <file.c> [-o output] [-run]
pub(in crate::shell) fn cmd_cc(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: cc <file.c> [-o output] [-run]\r\n");
        Uart10::puts("  Compiles C source via lobster-net MMIO compile proxy.\r\n");
        Uart10::puts("  -o <path>  Output path (default: /bin/<name without .c>)\r\n");
        Uart10::puts("  -run       Run after compiling\r\n");
        Uart10::puts("\r\nExample: cc hello.c -run\r\n");
        return 1;
    }

    let mut source_path: Option<&str> = None;
    let mut output_path: Option<&str> = None;
    let mut run_after = false;

    let mut i = 1;
    while i < argc {
        match args[i] {
            "-o" if i + 1 < argc => {
                output_path = Some(args[i + 1]);
                i += 1;
            }
            "-run" => run_after = true,
            s if !s.starts_with('-') && source_path.is_none() => {
                source_path = Some(s);
            }
            _ => {}
        }
        i += 1;
    }

    let source_path = match source_path {
        Some(p) => p,
        None => {
            crate::println!("cc: no source file specified");
            return 1;
        }
    };

    let full_source = resolve_path(source_path);

    // Read source file from VFS
    let source_data = match crate::fs::vfs::read_file(&full_source) {
        Ok(data) => data,
        Err(e) => {
            crate::println!("cc: cannot read {}: {:?}", full_source, e);
            return 1;
        }
    };

    if source_data.is_empty() {
        crate::println!("cc: {} is empty", full_source);
        return 1;
    }

    crate::println!(
        "cc: compiling {} ({} bytes)...",
        full_source,
        source_data.len()
    );

    // Determine output path
    let default_output = {
        let name = source_path.rsplit('/').next().unwrap_or(source_path);
        let stem = name.strip_suffix(".c").unwrap_or(name);
        alloc::string::String::from("/bin/") + stem
    };
    let output = output_path.map(resolve_path).unwrap_or(default_output);

    // Compile via lobster-net device
    let source_str = match core::str::from_utf8(&source_data) {
        Ok(s) => s,
        Err(_) => {
            crate::println!("cc: source file is not valid UTF-8");
            return 1;
        }
    };

    match crate::drivers::lobster_net::compile(source_str) {
        Some(elf) => {
            crate::println!("cc: compiled OK ({} bytes ELF)", elf.len());

            // Ensure /bin directory exists
            let _ = crate::fs::vfs::create_dir("/bin");

            match crate::fs::vfs::write_file(&output, &elf) {
                Ok(n) => crate::println!("cc: saved {} bytes to {}", n, output),
                Err(e) => {
                    crate::println!("cc: failed to write {}: {:?}", output, e);
                    return 1;
                }
            }

            if run_after {
                crate::println!("cc: running {}...", output);
                match crate::sched::spawn_from_path(&output, crate::sched::Priority::Normal) {
                    Some(pid) => {
                        crate::println!("cc: spawned PID {}", pid);
                        let exit_code = unsafe { crate::sched::run_and_wait(pid as u64) };
                        crate::println!("cc: process exited with code {}", exit_code);
                        // sh semantics: propagate the program's exit status
                        // through $? (and as cc's own exit status).
                        set_last_exit_code(exit_code as i32);
                        return exit_code as i32;
                    }
                    None => crate::println!("cc: failed to spawn process"),
                }
            }
            0
        }
        None => {
            crate::println!("cc: compilation failed (no response from compile proxy)");
            crate::println!("cc: ensure compile_server.py or lobster-net CMD=3 is available");
            1
        }
    }
}

fn bi_cc(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_cc(args, argc)
}

fn bi_vi(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_editor(args, argc)
}
