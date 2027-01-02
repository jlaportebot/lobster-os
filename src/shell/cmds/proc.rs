//! Shell commands: proc.

use crate::shell::prelude::*;

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    Builtin {
        names: &["ps", "procs"],
        run: bi_ps,
        io: Io::Writes,
    },
    Builtin {
        names: &["kill"],
        run: bi_kill,
        io: Io::Writes,
    },
    Builtin {
        names: &["run"],
        run: bi_run,
        io: Io::Console,
    },
    Builtin {
        names: &["python", "python3"],
        run: bi_python,
        io: Io::Console,
    },
    Builtin {
        names: &["preempt"],
        run: bi_preempt,
        io: Io::Console,
    },
    Builtin {
        names: &["svc"],
        run: bi_svc,
        io: Io::Console,
    },
    Builtin {
        names: &["runlevel"],
        run: bi_runlevel,
        io: Io::Console,
    },
    #[cfg(all(target_arch = "aarch64", not(feature = "std")))]
    Builtin {
        names: &["schedtest"],
        run: bi_schedtest,
        io: Io::Writes,
    },
    Builtin {
        names: &["frametimes"],
        run: bi_frametimes,
        io: Io::Writes,
    },
];

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
fn bi_schedtest(ctx: &Ctx) -> i32 {
    use crate::sched::{schedtest, timetest::Limits};
    if ctx.args.len() >= 2 && (ctx.args[1] == "smp" || ctx.args[1] == "--smp") {
        let passed = schedtest::run_smp(&mut |line| {
            ctx.out.puts(line);
            ctx.out.puts("\r\n");
        });
        let status = i32::from(!passed);
        ctx.out
            .puts(&alloc::format!("schedtest: exit status {status}\r\n"));
        return status;
    }
    if ctx.args.len() >= 2 && ctx.args[1] == "overflow" {
        schedtest::overflow();
        return 1;
    }
    let limit = |at: usize, default: u64| {
        if ctx.args.len() > at {
            ctx.args[at].parse().ok()
        } else {
            Some(default)
        }
    };
    let (Some(late_us), Some(wake_p99_us)) = (limit(1, 2000), limit(2, 200)) else {
        ctx.out
            .puts("usage: schedtest [late_us [wake_p99_us] | overflow]\r\n");
        return 1;
    };
    let limits = Limits {
        late_us,
        wake_p99_us,
    };
    let passed = schedtest::run(limits, &mut |line| {
        ctx.out.puts(line);
        ctx.out.puts("\r\n");
    });
    let status = i32::from(!passed);
    ctx.out
        .puts(&alloc::format!("schedtest: exit status {status}\r\n"));
    status
}

fn bi_frametimes(ctx: &Ctx) -> i32 {
    use crate::wm::frame_probe;
    if ctx.args.len() >= 2 && ctx.args[1] == "reset" {
        frame_probe::reset();
        return 0;
    }
    let report = frame_probe::report();
    let (interval, work) = (report.interval, report.work);
    ctx.out.puts(&alloc::format!(
        "frametimes: n={} interval_us p50={} p95={} max={} work_us p50={} p95={} max={}\r\n",
        report.frames,
        interval.p50,
        interval.p95,
        interval.max,
        work.p50,
        work.p95,
        work.max
    ));
    0
}

pub(in crate::shell) fn cmd_ps(out: &ShellOut) {
    // Use the scheduler's built-in print_status which dumps all tasks
    // Redirect scheduler output through our sink
    crate::sched::print_status_with(|line| out.puts(&alloc::format!("{}\r\n", line)));
}

pub(in crate::shell) fn cmd_kill(args: &[&str], argc: usize, out: &ShellOut) -> i32 {
    use crate::sched::KillResult;
    let (sig, first_pid) = match args
        .get(1)
        .and_then(|a| crate::sched::signal::parse_signal_option(a))
    {
        Some(sig) => (sig, 2),
        None => (crate::sched::signal::DEFAULT_KILL_SIGNAL, 1),
    };
    if argc <= first_pid {
        out.puts("Usage: kill [-9|-KILL|-TERM|-INT] <pid>...\r\n");
        return 1;
    }
    let mut status = 0;
    for arg in &args[first_pid..argc] {
        let Some(pid) = parse_u64(arg) else {
            out.puts("Invalid PID\r\n");
            status = 1;
            continue;
        };
        let msg = match crate::sched::signal_task(pid, sig) {
            KillResult::Terminated => alloc::format!("Killed PID {}\r\n", pid),
            KillResult::Ignored => alloc::format!("PID {} ignores signal {}\r\n", pid, sig),
            KillResult::Queued => {
                alloc::format!("Signal {} queued for PID {}'s handler\r\n", sig, pid)
            }
            KillResult::NoSuchTask => {
                status = 1;
                alloc::format!("kill: no such PID {}\r\n", pid)
            }
        };
        out.puts(&msg);
    }
    // Free the victims' memory and windows now so `ps`/`mem` are exact.
    crate::sched::reap_zombies();
    status
}

/// `preempt on|off|status` — S3: control the architectural-timer
/// (PPI 30) preemptive tick. `on` enables the GIC PPI + arms CNTP with
/// the tick interval and unmasked DAIF.I.
pub(in crate::shell) fn cmd_preempt(args: &[&str], argc: usize) -> i32 {
    #[cfg(target_arch = "aarch64")]
    if crate::platform::board().is_qemu_compat() {
        unsafe {
            let action = if argc >= 2 { args[1] } else { "status" };
            match action {
                "on" => {
                    // bcm2712 wiring: CNTP (EL1 physical timer) → PPI 29.
                    // Enable + priority + edge config.
                    crate::arch::gic::Gic::enable_ppi(29);
                    crate::arch::gic::Gic::set_priority(crate::arch::gic::IntId(29), 0x00);
                    crate::arch::gic::Gic::set_config(crate::arch::gic::IntId(29), 0b10);
                    // CRITICAL: QEMU's GIC resets PMR=0 which blocks ALL
                    // delivery (prio < PMR required). Allow all.
                    crate::arch::gic::Gic::set_priority_mask(0xFF);
                    if argc >= 3 && args[2] == "virt" {
                        // Virtual timer (CNTV, PPI 30) — Linux's choice.
                        crate::arch::gic::Gic::enable_ppi(30);
                        crate::arch::gic::Gic::set_priority(crate::arch::gic::IntId(30), 0x00);
                        crate::arch::gic::Gic::set_config(crate::arch::gic::IntId(30), 0b10);
                        crate::arch::gic::Gic::set_priority_mask(0xFF);
                        crate::arch::timer::Timer::enable_virt_timer(10);
                        crate::arch::cpu::enable_irqs();
                        Uart10::puts("preempt: VIRTUAL timer ON (PPI 30, 10ms)\r\n");
                    } else if argc >= 3 && args[2] == "notimer" {
                        // GIC + PMR only — for isolating vector issues from
                        // the arch timer itself.
                        Uart10::puts("preempt: GIC+PMR on, timer NOT armed\r\n");
                    } else {
                        // Arm the EL1 physical timer, 10ms period
                        // First tick delayed 500ms so it lands while
                        // the main loop idles (a 10ms first tick races
                        // the command-return path — observed as the
                        // abort-at-VA-0 storm). Handler re-arms at 10ms.
                        crate::arch::timer::Timer::enable_arch_timer(500);
                        Uart10::puts("preempt: architectural timer ON (PPI 29, 10ms slice)\r\n");
                    }
                    // Unmask IRQs for the thread scheduler.
                    crate::arch::cpu::enable_irqs();
                }
                "off" => {
                    // Mask the timer IRQ source: CTL Imask=1, Enable=0
                    core::arch::asm!("msr CNTP_CTL_EL0, xzr");
                    Uart10::puts("preempt: architectural timer OFF\r\n");
                }
                _ => {
                    let ctl: u64;
                    core::arch::asm!("mrs {}, CNTP_CTL_EL0", out(reg) ctl);
                    let isen0 = crate::arch::gic::Gic::dist_read32(0x100);
                    crate::println!(
                        "preempt: CNTFRQ={} CTL={:#x} ISENABLER0={:#010x} (PPI29={})",
                        crate::arch::timer::Timer::cntfrq(),
                        ctl,
                        isen0,
                        (isen0 >> 29) & 1
                    );
                }
            }
        }
        0
    } else {
        let _ = (args, argc);
        0
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (args, argc);
        Uart10::puts("preempt: not available on this build\r\n");
        1
    }
}

/// `python` — the MicroPython prompt. The built-in interpreter reads no
/// arguments, so a script named on the line is not run.
pub(in crate::shell) fn cmd_python(args: &[&str], argc: usize) -> i32 {
    let argv: Vec<&str> = if argc >= 2 {
        Vec::from(&["/bin/python", args[1]][..])
    } else {
        Vec::new()
    };
    match crate::sched::spawn_from_path_args("/bin/python", crate::sched::Priority::Normal, &argv) {
        Some(pid) => {
            if argc >= 2 {
                crate::println!("python: arguments are ignored; {} is not run", args[1]);
            }
            crate::println!("python: MicroPython REPL spawned as PID {}", pid);
            let exit_code = crate::sched::wait_for_user(pid);
            crate::println!("python: interpreter exited with code {}", exit_code);
            0
        }
        None => {
            Uart10::puts("python: /bin/python not found\r\n");
            1
        }
    }
}

pub(in crate::shell) fn cmd_run(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: run <path|demo> [priority] [&]\r\n");
        Uart10::puts("  run demo       Run built-in hello-EL0 test binary\r\n");
        Uart10::puts(
            "  run <path>     Load ELF from VFS and run it in the foreground (Ctrl+C stops it)\r\n",
        );
        Uart10::puts("  run <path> &   Spawn in the background — shell stays live\r\n");
        return 1;
    }

    // `run <path> &` — background (sliced) execution. The tokenizer strips
    // a trailing `&` into BG_PENDING (see execute pipeline); honor both.
    let bg = args[argc - 1] == "&";
    let argc_eff = if bg { argc - 1 } else { argc };
    let bg = bg || BG_PENDING.swap(false, core::sync::atomic::Ordering::Relaxed);

    if !bg {
        if let Some(busy) = crate::sched::foreground::foreground_pid() {
            crate::println!(
                "run: foreground job PID {} is still running (Ctrl+C or kill it, or use &)",
                busy
            );
            return 1;
        }
    }
    let Some((pid, label)) = spawn_run_target(args, argc_eff) else {
        crate::println!("run: failed to spawn {}", args[1]);
        return 1;
    };
    // Both modes run as sliced tasks: the timer ends a slice, the main
    // loop keeps ticking, and the foreground job reports its exit later.
    crate::sched::mark_bg(pid);
    if bg {
        crate::println!("run: {} spawned as PID {} (background)", label, pid);
        return 0;
    }
    crate::println!("run: {} spawned as PID {}", label, pid);
    foreground::begin(pid);
    0
}

/// Spawn the program named by `run`'s arguments. Returns its PID and a
/// display label.
pub(in crate::shell) fn spawn_run_target(
    args: &[&str],
    argc_eff: usize,
) -> Option<(crate::sched::Pid, String)> {
    if args[1] == "demo" {
        crate::println!("run: built-in demo removed; provide an ELF path (e.g. /bin/hello)");
        return None;
    }
    let priority = if argc_eff >= 3 {
        match args[2] {
            "high" | "hi" => crate::sched::Priority::High,
            "low" => crate::sched::Priority::Low,
            _ => crate::sched::Priority::Normal,
        }
    } else {
        crate::sched::Priority::Normal
    };
    let path = resolve_path(args[1]);
    // C8: pass trailing tokens as argv to the program.
    let extra: Vec<&str> = args[2..argc_eff].to_vec();
    let pid = crate::sched::spawn_from_path_args(&path, priority, &extra)?;
    Some((pid, path))
}

pub(in crate::shell) fn cmd_svc(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: svc <list|start|stop|restart> [name]\r\n");
        return 1;
    }
    match args[1] {
        "list" | "ls" => {
            let services = crate::sched::init::list_services();
            if services.is_empty() {
                Uart10::puts("No services registered.\r\n");
                return 0;
            }
            let rl = crate::sched::init::current_runlevel();
            crate::println!("Runlevel: {} ({})", rl.as_u8(), rl.name());
            crate::println!(
                "{:-32} {:10} {:6} {:4} {}",
                "SERVICE",
                "STATE",
                "PID",
                "REST",
                "CRIT"
            );
            for svc in &services {
                let crit = if svc.critical { "*" } else { " " };
                let pid_str = if svc.pid == 0 {
                    alloc::string::String::from("-")
                } else {
                    alloc::format!("{}", svc.pid)
                };
                crate::println!(
                    "{:32} {:10} {:6} {:4} {}",
                    svc.name_str(),
                    svc.state.name(),
                    pid_str,
                    svc.restart_count,
                    crit
                );
            }
            crate::println!("{} service(s) registered", services.len());
            0
        }
        "start" => {
            if argc < 3 {
                Uart10::puts("Usage: svc start <name>\r\n");
                return 1;
            }
            let name = args[2];
            if crate::sched::init::start_by_name(name) {
                crate::println!("svc: started '{}'", name);
                0
            } else {
                crate::println!("svc: failed to start '{}'", name);
                1
            }
        }
        "stop" => {
            if argc < 3 {
                Uart10::puts("Usage: svc stop <name>\r\n");
                return 1;
            }
            let name = args[2];
            if crate::sched::init::stop_by_name(name) {
                crate::println!("svc: stopped '{}'", name);
                0
            } else {
                crate::println!("svc: failed to stop '{}'", name);
                1
            }
        }
        "restart" => {
            if argc < 3 {
                Uart10::puts("Usage: svc restart <name>\r\n");
                return 1;
            }
            let name = args[2];
            if crate::sched::init::restart_by_name(name) {
                crate::println!("svc: restarted '{}'", name);
                0
            } else {
                crate::println!("svc: failed to restart '{}'", name);
                1
            }
        }
        "reset" => {
            if argc < 3 {
                Uart10::puts("Usage: svc reset <name>\r\n");
                return 1;
            }
            let name = args[2];
            if crate::sched::init::reset_by_name(name) {
                crate::println!("svc: reset '{}' (now Stopped, ready to start)", name);
                0
            } else {
                crate::println!("svc: failed to reset '{}' (not in Failed state?)", name);
                1
            }
        }
        "deps" => {
            if argc < 3 {
                Uart10::puts("Usage: svc deps <name>\r\n");
                return 1;
            }
            let name = args[2];
            crate::sched::init::print_deps(name);
            0
        }
        _ => {
            Uart10::puts("Usage: svc <list|start|stop|restart|reset|deps> [name]\r\n");
            1
        }
    }
}

pub(in crate::shell) fn cmd_runlevel(args: &[&str], argc: usize) -> i32 {
    if argc < 2 || args[1] == "get" {
        let rl = crate::sched::init::current_runlevel();
        crate::println!("Runlevel: {} ({})", rl.as_u8(), rl.name());
        return 0;
    }
    if args[1] == "set" {
        if argc < 3 {
            Uart10::puts("Usage: runlevel set <N>\r\n");
            Uart10::puts("  0=halt 1=single 2=multi 3=network 4=graphical 6=reboot\r\n");
            return 1;
        }
        match parse_u32(args[2]) {
            Some(v) => match crate::sched::init::Runlevel::from_u8(v as u8) {
                Some(rl) => {
                    if crate::sched::init::switch_runlevel(rl) {
                        crate::println!("Runlevel set to {} ({})", rl.as_u8(), rl.name());
                        0
                    } else {
                        crate::println!("Failed to transition to runlevel {}", v);
                        1
                    }
                }
                None => {
                    Uart10::puts("Invalid runlevel. Use: 0,1,2,3,4,6\r\n");
                    1
                }
            },
            None => {
                Uart10::puts("Invalid runlevel number\r\n");
                1
            }
        }
    } else {
        Uart10::puts("Usage: runlevel [get|set <N>]\r\n");
        Uart10::puts("  0=halt 1=single 2=multi 3=network 4=graphical 6=reboot\r\n");
        1
    }
}

fn bi_ps(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_ps(out);
    0
}

fn bi_kill(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;
    cmd_kill(args, argc, out)
}

fn bi_run(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_run(args, argc)
}

fn bi_python(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_python(args, argc)
}

fn bi_preempt(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_preempt(args, argc)
}

fn bi_svc(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_svc(args, argc)
}

fn bi_runlevel(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_runlevel(args, argc)
}
