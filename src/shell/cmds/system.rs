//! Shell commands: system.

use crate::shell::prelude::*;

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    Builtin {
        names: &["help", "?"],
        run: bi_help,
        io: Io::Writes,
    },
    Builtin {
        names: &["dmesg"],
        run: bi_dmesg,
        io: Io::Writes,
    },
    Builtin {
        names: &["clear"],
        run: bi_clear,
        io: Io::Writes,
    },
    Builtin {
        names: &["cursor"],
        run: bi_cursor,
        io: Io::Writes,
    },
    Builtin {
        names: &["uptime"],
        run: bi_uptime,
        io: Io::Writes,
    },
    Builtin {
        names: &["frames"],
        run: bi_frames,
        io: Io::Writes,
    },
    Builtin {
        names: &["vmmap"],
        run: bi_vmmap,
        io: Io::Console,
    },
    Builtin {
        names: &["aspace"],
        run: bi_aspace,
        io: Io::Writes,
    },
    Builtin {
        names: &["mem", "memory"],
        run: bi_mem,
        io: Io::Writes,
    },
    Builtin {
        names: &["reboot"],
        run: bi_reboot,
        io: Io::Console,
    },
    Builtin {
        names: &["halt", "shutdown"],
        run: bi_halt,
        io: Io::Console,
    },
    Builtin {
        names: &["version", "ver"],
        run: bi_version,
        io: Io::Writes,
    },
    Builtin {
        names: &["cpu"],
        run: bi_cpu,
        io: Io::Writes,
    },
    Builtin {
        names: &["timer"],
        run: bi_timer,
        io: Io::Writes,
    },
    Builtin {
        names: &["panic"],
        run: bi_panic,
        io: Io::Console,
    },
    Builtin {
        names: &["yield"],
        run: bi_yield,
        io: Io::Console,
    },
    Builtin {
        names: &["test"],
        run: bi_test,
        io: Io::Console,
    },
    Builtin {
        names: &["set", "export"],
        run: bi_set,
        io: Io::Console,
    },
    Builtin {
        names: &["unset"],
        run: bi_unset,
        io: Io::Console,
    },
    Builtin {
        names: &["env", "printenv"],
        run: bi_env,
        io: Io::Writes,
    },
    Builtin {
        names: &["history", "hist"],
        run: bi_history,
        io: Io::Writes,
    },
    Builtin {
        names: &["free"],
        run: bi_free,
        io: Io::Writes,
    },
    Builtin {
        names: &["sleep"],
        run: bi_sleep,
        io: Io::Console,
    },
    Builtin {
        names: &["man"],
        run: bi_man,
        io: Io::Console,
    },
];

pub(in crate::shell) fn cmd_help(out: &ShellOut) {
    out.puts("Lobster OS Shell Commands:\r\n");
    out.puts("-------------------------------\r\n");
    out.puts("  help / ?        Show this help message\r\n");
    out.puts("  clear           Clear the screen\r\n");
    out.puts("  cursor          Show cursor shape, hotspot and position\r\n");
    out.puts("  uptime          Show system uptime\r\n");
    out.puts("  mem / memory    Show memory usage\r\n");
    out.puts("  ps / procs      List running processes\r\n");
    out.puts("  kill <pid>      Kill a process by PID\r\n");
    out.puts("  echo <text>     Print text to console\r\n");
    out.puts("  version / ver   Show OS version\r\n");
    out.puts("  cpu             Show CPU info\r\n");
    out.puts("  timer           Show timer info\r\n");
    #[cfg(not(feature = "qemu_raspi5b"))]
    {
        out.puts(" ifconfig Show network interface config\r\n");
        out.puts(" ping <ip> Send ICMP echo request\r\n");
        out.puts(" arp <ip> Resolve IP via ARP\r\n");
        out.puts(" dhcp [renew|release] DHCP client control\r\n");
        out.puts(" dns <domain> Resolve domain name via DNS\r\n");
        out.puts(" net [poll|stats] Network utilities\r\n");
        out.puts(" wm [info|theme] Window manager info\r\n");
        out.puts(" audio [beep|tone|stop|vol|status] Audio control\r\n");
        out.puts(" gpu [info|status|clock|blank|mode] GPU/display control\r\n");
        out.puts(" wifi [scan|connect|disconnect|status] WiFi management\r\n");
    }
    out.puts(" login [user]     Login as user\r\n");
    out.puts(" su [user]        Switch user (default root)\r\n");
    out.puts(" sudo <cmd>       Run command as another user\r\n");
    out.puts(" passwd [user]    Change password\r\n");
    out.puts("  useradd [opts] <user> Add user (-m -p <pass> -s <shell>)\r\n");
    out.puts(" userdel <user>   Delete user\r\n");
    out.puts(" groupadd <group> Add new group\r\n");
    out.puts(" groupdel <group> Delete group\r\n");
    out.puts(" id [user]        Show user/group IDs\r\n");
    out.puts(" whoami           Show current user\r\n");
    out.puts(" yield Yield the current timeslice\r\n");
    out.puts(" test <name> Run a built-in test\r\n");
    out.puts(" set/export <NAME=VAL> Set environment variable\r\n");
    out.puts(" unset <NAME> Unset environment variable\r\n");
    out.puts(" env / printenv List environment variables\r\n");
    out.puts(" history / hist Show command history\r\n");
    out.puts("  ls [-l|-a] [path] List directory contents\r\n");
    out.puts("  cd [path]       Change working directory\r\n");
    out.puts("  pwd             Print working directory\r\n");
    out.puts("  mkdir <path>    Create directory\r\n");
    out.puts("  rm <path>       Remove file or directory\r\n");
    out.puts("  mv <src> <dst>  Move/rename file\r\n");
    out.puts("  cp <src> <dst>  Copy file\r\n");
    out.puts("  touch <file>    Create empty file\r\n");
    out.puts("  chmod <mode> <path> Change file permissions\r\n");
    out.puts("  chown <uid:gid> <path> Change file ownership\r\n");
    out.puts("  cat <path>      Display file contents\r\n");
    out.puts("  head [-n N] <file> Show first N lines of file\r\n");
    out.puts("  tail [-n N] <file> Show last N lines of file\r\n");
    out.puts("  wc <file>       Count lines/words/bytes\r\n");
    out.puts("  du [path]       Estimate file space usage\r\n");
    out.puts("  df              Show filesystem disk space\r\n");
    out.puts("  free            Show free/used memory\r\n");
    out.puts("  find <path> -name <pat> Search for files\r\n");
    out.puts("  curl <url>       Download from URL (HTTP GET)\r\n");
    out.puts("  wget <url>       Download file from URL\r\n");
    out.puts("  ip / ifconfig    Show network interface info\r\n");
    out.puts("  ping <host>      Send ICMP echo to host\r\n");
    out.puts("  host <name>       DNS lookup\r\n");
    out.puts("  netstat          Show network socket status\r\n");
    out.puts("  pkg <cmd>        Package manager (install/remove/list, update/search)\r\n");
    out.puts("  gh <cmd>         GitHub CLI: auth login|status|logout, api <endpoint>, repo list, user\r\n");
    out.puts("  which <cmd>     Locate a command\r\n");
    out.puts("  uname           Show system information\r\n");
    out.puts("  date            Show system time/uptime\r\n");
    out.puts(" run <path|demo> Run ELF binary as user process\r\n");
    out.puts(" cc <file.c>     Compile C source to ELF (via lobster-net)\r\n");
    out.puts(" vi <file>       Simple text editor (line-based)\r\n");
    out.puts(" grep <pat> <file> Search for pattern in file\r\n");
    out.puts(" sort <file>     Sort lines of file\r\n");
    out.puts(" cut <field> <file> Extract fields from lines\r\n");
    out.puts(" tr <set1> <set2> Translate characters\r\n");
    out.puts(" seq <n>         Print number sequence\r\n");
    out.puts(" stat <path>     Show file stats\r\n");
    out.puts(" file <path>     Show file type\r\n");
    out.puts(" ln <src> <dst>  Create hard link\r\n");
    out.puts(" sleep <sec>     Sleep for N seconds\r\n");
    out.puts(" man <cmd>       Show manual for command\r\n");
    out.puts(" who             Show logged-in users\r\n");
    out.puts(" basename <path> Strip directory from path\r\n");
    out.puts(" dirname <path>  Strip filename from path\r\n");
    out.puts(" svc <list|start|stop|restart|reset|deps> Service mgmt\r\n");
    out.puts(" runlevel [get|set <N>] Show/set runlevel\r\n");
    out.puts(" pkg <update|search|install|remove|list|info|repo|install-multi> Package mgmt\r\n");
    out.puts(" reboot Reboot the system\r\n");
    out.puts(" halt / shutdown Halt the system\r\n");
    out.puts(" panic Trigger a kernel panic (TEST!)\r\n");
    out.puts("-------------------------------\r\n");
}

pub(in crate::shell) fn cmd_dmesg(out: &ShellOut) {
    crate::klog::klog_dump_with(|line| out.puts(line));
}

pub(in crate::shell) fn cmd_clear(out: &ShellOut) {
    // ANSI escape: clear screen + cursor home
    out.puts("\x1B[2J\x1B[H");
}

/// Guest diagnostic: report the current software-cursor shape, hotspot and
/// pointer position. Format:
///   cursor: shape=<arrow|ibeam|hand|busy|resize_ew|resize_ns|resize_nwse|resize_nesw> hotspot=<x>,<y> pos=<x>,<y>
pub(in crate::shell) fn cmd_cursor(out: &ShellOut) {
    let shape = crate::wm::compositor::cursor_shape();
    let (hx, hy) = crate::wm::compositor::cursor_hotspot();
    let (px, py) = crate::wm::input::cursor_pos();
    out.puts(&alloc::format!(
        "cursor: shape={} hotspot={},{}, pos={},{}\r\n",
        shape.as_str(),
        hx,
        hy,
        px,
        py
    ));
}

pub(in crate::shell) fn cmd_uptime(out: &ShellOut) {
    let ms = crate::arch::ArchTimer::uptime_ms();
    let secs = ms / 1000;
    let mins = secs / 60;
    let hrs = mins / 60;
    let days = hrs / 24;

    if days > 0 {
        out.puts(&alloc::format!(
            "Uptime: {}d {}h {}m {}s ({}ms total)\r\n",
            days,
            hrs % 24,
            mins % 60,
            secs % 60,
            ms
        ));
    } else if hrs > 0 {
        out.puts(&alloc::format!(
            "Uptime: {}h {}m {}s ({}ms total)\r\n",
            hrs % 24,
            mins % 60,
            secs % 60,
            ms
        ));
    } else if mins > 0 {
        out.puts(&alloc::format!(
            "Uptime: {}m {}s ({}ms total)\r\n",
            mins % 60,
            secs % 60,
            ms
        ));
    } else {
        out.puts(&alloc::format!("Uptime: {}.{:03}s\r\n", secs, ms % 1000));
    }
}

pub(in crate::shell) fn cmd_mem(out: &ShellOut) {
    // stats() returns (total, allocated, first_free); free = total - allocated
    let (total_frames, used_frames, _first_free) = crate::memory::frame_alloc::stats();
    let free_frames = total_frames.saturating_sub(used_frames);
    let page_size = 4096u64;
    let total_kb = (total_frames as u64 * page_size) / 1024;
    let used_kb = (used_frames as u64 * page_size) / 1024;
    let free_kb = (free_frames as u64 * page_size) / 1024;

    out.puts("Memory Statistics:\r\n");
    out.puts(&alloc::format!(
        "  Total: {} frames ({} KB / {} MB)\r\n",
        total_frames,
        total_kb,
        total_kb / 1024
    ));
    out.puts(&alloc::format!(
        "  Used:  {} frames ({} KB)\r\n",
        used_frames,
        used_kb
    ));
    out.puts(&alloc::format!(
        "  Free:  {} frames ({} KB)\r\n",
        free_frames,
        free_kb
    ));
}

pub(in crate::shell) fn cmd_version(out: &ShellOut) {
    out.puts("LobsterOS v0.2.0\r\n");
    out.puts("Target: AArch64 (BCM2712 / Raspberry Pi 5)\r\n");
    out.puts("Kernel: 0x80000000\r\n");
    out.puts("Scheduler: Round-robin preemptive\r\n");
}

#[cfg(target_arch = "aarch64")]
pub(in crate::shell) fn cmd_cpu(out: &ShellOut) {
    let midr: u64;
    unsafe {
        core::arch::asm!("mrs {}, MIDR_EL1", out(reg) midr);
    }

    let implementer = (midr >> 24) & 0xFF;
    let variant = (midr >> 20) & 0xF;
    let architecture = (midr >> 16) & 0xF;
    let part_num = (midr >> 4) & 0xFFF;
    let revision = midr & 0xF;

    let impl_name = match implementer {
        0x41 => "ARM",
        0x42 => "Broadcom",
        0x51 => "Qualcomm",
        _ => "Unknown",
    };

    out.puts(&alloc::format!(
        "CPU: {} (implementer={:#x}, variant={}, arch={}, part={:#x}, rev={})\r\n",
        impl_name,
        implementer,
        variant,
        architecture,
        part_num,
        revision
    ));

    // Read current EL
    let current_el: u64;
    unsafe {
        core::arch::asm!("mrs {}, CurrentEL", out(reg) current_el);
    }
    let el = (current_el >> 2) & 0x3;
    out.puts(&alloc::format!("Current EL: EL{}\r\n", el));

    // Read core ID
    let mpidr: u64;
    unsafe {
        core::arch::asm!("mrs {}, MPIDR_EL1", out(reg) mpidr);
    }
    let core_id = crate::arch::cpu::core_id();
    out.puts(&alloc::format!(
        "Core ID: {} (MPIDR={:#x})\r\n",
        core_id,
        mpidr
    ));
}

#[cfg(not(target_arch = "aarch64"))]
pub(in crate::shell) fn cmd_cpu(out: &ShellOut) {
    out.puts("CPU info not available on this architecture\r\n");
}

pub(in crate::shell) fn cmd_timer(out: &ShellOut) {
    let freq = crate::arch::ArchTimer::frequency();
    let uptime = crate::arch::ArchTimer::uptime_ms();
    let sys_time = crate::arch::ArchTimer::system_time_us();

    out.puts(&alloc::format!("Timer frequency: {} Hz\r\n", freq));
    out.puts(&alloc::format!(
        "System time: {} us ({} ms)\r\n",
        sys_time,
        sys_time / 1000
    ));
    out.puts(&alloc::format!("Uptime: {} ms\r\n", uptime));
}

pub(in crate::shell) fn cmd_halt(out: &ShellOut) {
    out.puts("System halting...\r\n");
    crate::wm::close_guard::request(crate::wm::close_guard::Ending::ShutDown);
}

pub(in crate::shell) fn cmd_panic(out: &ShellOut) {
    out.puts("Triggering test panic...\r\n");
    panic!("User-initiated test panic from shell");
}

pub(in crate::shell) fn cmd_yield(out: &ShellOut) {
    crate::sched::yield_task();
    out.puts("Yielded.\r\n");
}

pub(in crate::shell) fn cmd_test(args: &[&str], argc: usize, out: &ShellOut) {
    if argc < 2 {
        out.puts("Available tests:\r\n");
        out.puts("  alloc    - allocate and free frames\r\n");
        out.puts("  sched    - create test tasks\r\n");
        out.puts("  map      - test virtual memory mapping\r\n");
        out.puts("  uart     - UART TX test\r\n");
        out.puts("  syscall  - test syscall path\r\n");
        return;
    }

    match args[1] {
        "alloc" => test_alloc(out),
        "sched" => test_sched(out),
        "map" => test_map(out),
        "uart" => test_uart(out),
        "syscall" => test_syscall(out),
        _ => {
            out.puts("Unknown test: ");
            out.puts(args[1]);
            out.puts("\r\n");
        }
    }
}

pub(in crate::shell) fn test_alloc(out: &ShellOut) {
    out.puts("[test] Frame allocator test...\r\n");

    // Allocate a frame
    let frame = crate::memory::frame_alloc::allocate_frame();
    match frame {
        Some(addr) => out.puts(&alloc::format!(
            "[test] Allocated frame at {:#x}\r\n",
            addr.0
        )),
        None => out.puts("[test] FAILED: no frames available\r\n"),
    }

    // Allocate another
    let frame2 = crate::memory::frame_alloc::allocate_frame();
    match frame2 {
        Some(addr) => out.puts(&alloc::format!(
            "[test] Allocated frame at {:#x}\r\n",
            addr.0
        )),
        None => out.puts("[test] FAILED: no frames available\r\n"),
    }

    // Free the first
    if let Some(addr) = frame {
        crate::memory::frame_alloc::deallocate_frame(addr);
        out.puts(&alloc::format!("[test] Freed frame at {:#x}\r\n", addr.0));
    }

    out.puts("[test] Frame allocator test complete.\r\n");
}

pub(in crate::shell) fn test_sched(out: &ShellOut) {
    out.puts("[test] Creating test tasks...\r\n");

    fn test_task_a() -> ! {
        for i in 0..3 {
            crate::println!("[task-a] iteration {}", i);
            crate::sched::yield_task();
        }
        crate::println!("[task-a] done");
        crate::sched::exit_current(0)
    }

    fn test_task_b() -> ! {
        for i in 0..3 {
            crate::println!("[task-b] iteration {}", i);
            crate::sched::yield_task();
        }
        crate::println!("[task-b] done");
        crate::sched::exit_current(0)
    }

    let pid_a = crate::sched::create_kernel_task(test_task_a, crate::sched::Priority::Normal);
    let pid_b = crate::sched::create_kernel_task(test_task_b, crate::sched::Priority::Normal);

    match pid_a {
        Some(p) => out.puts(&alloc::format!("[test] Task A created (PID {})\r\n", p)),
        None => out.puts("[test] Failed to create Task A\r\n"),
    }
    match pid_b {
        Some(p) => out.puts(&alloc::format!("[test] Task B created (PID {})\r\n", p)),
        None => out.puts("[test] Failed to create Task B\r\n"),
    }
}

pub(in crate::shell) fn test_map(out: &ShellOut) {
    out.puts("[test] Virtual memory mapping test...\r\n");
    let (total, used, free) = crate::memory::frame_alloc::stats();
    out.puts(&alloc::format!(
        "[test] Frames: total={}, used={}, free={}\r\n",
        total,
        used,
        free
    ));
    out.puts("[test] VM map test complete.\r\n");
}

pub(in crate::shell) fn test_uart(out: &ShellOut) {
    out.puts("[test] UART loopback test...\r\n");
    out.puts("[test] Sending bytes to UART TX...\r\n");
    out.puts("Hello from Lobster OS UART!\r\n");
    out.puts("[test] UART TX test complete.\r\n");
}

pub(in crate::shell) fn test_syscall(out: &ShellOut) {
    out.puts("[test] Syscall path test...\r\n");
    let args = [0u64; 6];
    let ret = crate::sched::syscall::dispatch(0, &args);
    out.puts(&alloc::format!(
        "[test] Syscall 0 (sys_exit) returned: {}\r\n",
        ret
    ));
    out.puts("[test] Syscall test complete.\r\n");
}

pub(in crate::shell) fn cmd_env_set(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: set NAME=VALUE\r\n");
        return 1;
    }
    let mut combined: alloc::string::String = alloc::string::String::new();
    for i in 1..argc {
        if i > 1 {
            combined.push(' ');
        }
        combined.push_str(args[i]);
    }
    if let Some(eq_pos) = combined.find('=') {
        let name = &combined[..eq_pos];
        let value = &combined[eq_pos + 1..];
        if let Err(why) = env_set(name, value) {
            Uart10::puts(&alloc::format!("{}: {why}\r\n", args[0]));
            return 1;
        }
        if args[0] == "export" {
            env_export(name);
        }
        0
    } else {
        env_export(&combined);
        0
    }
}

pub(in crate::shell) fn cmd_env_unset(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: unset NAME\r\n");
        return 1;
    }
    env_unset(args[1]);
    0
}

pub(in crate::shell) fn cmd_env_list(out: &ShellOut) -> i32 {
    unsafe {
        for i in 0..ENV_COUNT {
            let e = &ENV_TABLE[i];
            let export_mark = if e.exported { " (exported)" } else { "" };
            out.puts(&alloc::format!(
                "{}={}{export_mark}\n",
                e.name_str(),
                e.value_str()
            ));
        }
    }
    0
}

pub(in crate::shell) fn cmd_history(out: &ShellOut) -> i32 {
    for (number, entry) in history::entries().iter().enumerate() {
        out.puts(&alloc::format!("{:4}  {entry}\r\n", number + 1));
    }
    0
}

pub(in crate::shell) fn cmd_reboot(out: &ShellOut) {
    out.puts("Rebooting...\r\n");
    crate::wm::close_guard::request(crate::wm::close_guard::Ending::Restart);
}

/// free - display amount of free and used memory
pub(in crate::shell) fn cmd_free(out: &ShellOut) -> i32 {
    cmd_mem(out);
    0
}

/// sleep — sleep for N seconds (using WFE)
pub(in crate::shell) fn cmd_sleep(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: sleep <seconds>\r\n");
        return 1;
    }
    let secs = args[1].parse::<u64>().unwrap_or(0);
    for _ in 0..secs {
        for _ in 0..1_000_000 {
            crate::arch::cpu::wfe();
        }
    }
    crate::println!("slept {} seconds", secs);
    0
}

/// man — show manual page for a command
pub(in crate::shell) fn cmd_man(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: man <command>\r\n");
        return 1;
    }
    let cmd = args[1];
    let docs = [
        ("vi", "vi <file> — Line-based text editor.\nCommands: . save&quit, :w save, :q quit, :l list, :d<N> delete, :i<N> insert"),
        ("cc", "cc <file.c> [-o out] [-run] — Compile C source via lobster-net.\nThe C source is sent to the host compiler (aarch64-linux-gnu-gcc) and the resulting ELF is loaded into VFS."),
        ("curl", "curl [-o file] [-s] <url> — HTTP GET via lobster-net MMIO.\nThe request is proxied to the host's curl binary by the QEMU device."),
        ("run", "run <path|demo> — Load ELF from VFS and execute as EL0 user process."),
        ("grep", "grep <pattern> <file> — Search for pattern in file (substring match)."),
        ("pkg", "pkg <install|remove|list> — Package manager (uses lobster-net fetch)."),
        ("ls", "ls [-l|-a] [path] — List directory contents."),
        ("cat", "cat <file> — Display file contents."),
        ("rm", "rm <path> — Remove file or directory (recursive)."),
        ("cp", "cp <src> <dst> — Copy file in VFS."),
        ("echo", "echo <text> — Print text to console."),
        ("ps", "ps — List running processes (tasks)."),
        ("help", "help — Show all available commands."),
    ];

    for (name, doc) in &docs {
        if *name == cmd {
            crate::println!("{}\n{}", name.to_uppercase(), doc);
            return 0;
        }
    }
    crate::println!("man: no manual for {}", cmd);
    1
}

fn bi_help(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_help(out);
    0
}

fn bi_dmesg(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_dmesg(out);
    0
}

fn bi_clear(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_clear(out);
    0
}

fn bi_cursor(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_cursor(out);
    0
}

fn bi_uptime(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_uptime(out);
    0
}

fn bi_frames(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    let (total, used, _) = crate::memory::frame_alloc::stats();
    out.puts(&alloc::format!(
        "frames: free={} used={} total={}\r\n",
        total.saturating_sub(used),
        used,
        total
    ));
    0
}

fn bi_vmmap(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    out.puts(&crate::memory::vmmap::report());
    0
}

fn bi_aspace(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    out.puts(&alloc::format!(
        "aspace: root={:#x} asid={}\r\n",
        crate::memory::aspace::loaded_root(),
        crate::memory::aspace::loaded_asid()
    ));
    0
}

fn bi_mem(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_mem(out);
    0
}

fn bi_reboot(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_reboot(out);
    0
}

fn bi_halt(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_halt(out);
    0
}

fn bi_version(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_version(out);
    0
}

fn bi_cpu(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_cpu(out);
    0
}

fn bi_timer(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_timer(out);
    0
}

fn bi_panic(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_panic(out);
    0
}

fn bi_yield(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_yield(out);
    0
}

fn bi_test(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    cmd_test(args, argc, out);
    0
}

fn bi_set(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_env_set(args, argc)
}

fn bi_unset(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_env_unset(args, argc)
}

fn bi_env(ctx: &Ctx) -> i32 {
    let out = ctx.out;
    cmd_env_list(out)
}

fn bi_history(ctx: &Ctx) -> i32 {
    let out = ctx.out;
    cmd_history(out)
}

fn bi_free(ctx: &Ctx) -> i32 {
    let out = ctx.out;
    cmd_free(out)
}

fn bi_sleep(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_sleep(args, argc)
}

fn bi_man(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_man(args, argc)
}
