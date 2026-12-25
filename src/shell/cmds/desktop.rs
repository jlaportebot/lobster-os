//! Shell commands: desktop.

use crate::shell::prelude::*;

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    Builtin {
        names: &["frametimes"],
        run: |ctx| cmd_frametimes(ctx.args, ctx.args.len(), ctx.out),
        io: Io::Writes,
    },
    #[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
    Builtin {
        names: &["wm"],
        run: bi_wm,
        io: Io::Console,
    },
    #[cfg(target_arch = "x86_64")]
    Builtin {
        names: &["wm"],
        run: bi_wm_2,
        io: Io::Console,
    },
    Builtin {
        names: &["wmconfig"],
        run: bi_wmconfig,
        io: Io::Console,
    },
    Builtin {
        names: &["theme"],
        run: bi_theme,
        io: Io::Console,
    },
    Builtin {
        names: &["wallpaper"],
        run: bi_wallpaper,
        io: Io::Console,
    },
    Builtin {
        names: &["resolution"],
        run: bi_resolution,
        io: Io::Console,
    },
    Builtin {
        names: &["wins"],
        run: bi_wins,
        io: Io::Writes,
    },
    Builtin {
        names: &["accent"],
        run: bi_accent,
        io: Io::Console,
    },
    Builtin {
        names: &["rclick"],
        run: bi_rclick,
        io: Io::Console,
    },
    Builtin {
        names: &["gkey"],
        run: bi_gkey,
        io: Io::Console,
    },
    Builtin {
        names: &["alttab"],
        run: bi_alttab,
        io: Io::Console,
    },
    Builtin {
        names: &["tray"],
        run: bi_tray,
        io: Io::Console,
    },
    Builtin {
        names: &["notify"],
        run: bi_notify,
        io: Io::Console,
    },
    Builtin {
        names: &["app"],
        run: bi_app,
        io: Io::Console,
    },
    Builtin {
        names: &["dialog"],
        run: bi_dialog,
        io: Io::Console,
    },
    Builtin {
        names: &["taskbar"],
        run: bi_taskbar,
        io: Io::Console,
    },
    Builtin {
        names: &["menu"],
        run: bi_menu,
        io: Io::Console,
    },
    #[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
    Builtin {
        names: &["panel"],
        run: bi_panel,
        io: Io::Console,
    },
    #[cfg(target_arch = "x86_64")]
    Builtin {
        names: &["panel"],
        run: bi_panel_2,
        io: Io::Console,
    },
];

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
pub(in crate::shell) fn cmd_wm(args: &[&str], argc: usize, out: &ShellOut) {
    if argc < 2 {
        out.puts("Usage: wm <info|theme|composite|wallpaper>\r\n");
        return;
    }
    match args[1] {
        "info" => {
            let info = crate::wm::compositor::fb_info();
            match info {
                Some(info) => {
                    out.puts("Window Manager:\r\n");
                    out.puts(&alloc::format!(
                        "  Resolution: {}x{}\r\n",
                        info.width,
                        info.height
                    ));
                    out.puts(&alloc::format!("  BPP: {}\r\n", info.bpp));
                    out.puts(&alloc::format!("  Pitch: {}\r\n", info.pitch));
                    out.puts(&alloc::format!(
                        "  Windows: {}\r\n",
                        crate::wm::window::count()
                    ));
                }
                None => {
                    out.puts("Compositor not initialized\r\n");
                }
            }
        }
        "theme" => {
            let name = crate::wm::theme::current_name();
            out.puts(&alloc::format!("Current theme: {}\r\n", name));
        }
        "composite" => {
            crate::wm::compositor::composite();
            out.puts("Composited.\r\n");
        }
        "wallpaper" => {
            out.puts(&alloc::format!(
                "{}\r\n",
                crate::wm::wallpaper::shell_command(&args[1..argc])
            ));
        }
        _ => Uart10::puts("Usage: wm <info|theme|composite|wallpaper>\\r\\r\\n"),
    }
}

/// Panel shell command
#[cfg(not(feature = "qemu_raspi5b"))]
pub(in crate::shell) fn cmd_panel(args: &[&str], argc: usize) {
    if argc < 2 {
        Uart10::puts("Usage: panel <toggle|show|hide>\\r\\n");
        return;
    }
    match args[1] {
        "toggle" => {
            crate::wm::panel::toggle();
            let state = if crate::wm::panel::is_visible() {
                "shown"
            } else {
                "hidden"
            };
            crate::println!("[panel] Panel {}", state);
        }
        "show" => {
            crate::wm::panel::set_visible(true);
            crate::println!("[panel] Panel shown");
        }
        "hide" => {
            crate::wm::panel::set_visible(false);
            crate::println!("[panel] Panel hidden");
        }
        _ => Uart10::puts("Usage: panel <toggle|show|hide>\\r\\n"),
    }
}

/// `dialog alert|confirm <text>` raises a modal dialog; `dialog result`
/// prints (and consumes) the last answer. Lets the modal stack be exercised
/// from the shell, since no app raises dialogs yet.
pub(in crate::shell) fn cmd_dialog(args: &[&str], argc: usize) {
    #[cfg(target_arch = "aarch64")]
    {
        use crate::wm::dialog;
        let text = if argc >= 3 { args[2] } else { "Are you sure?" };
        match args.get(1).copied() {
            Some("alert") if argc >= 2 => dialog::alert("Alert", text),
            Some("confirm") if argc >= 2 => dialog::confirm("Confirm", text),
            Some("result") => match dialog::take_result() {
                Some(result) => crate::println!("dialog: result {}", result),
                None => crate::println!("dialog: result none"),
            },
            _ => crate::println!("dialog: usage: dialog alert|confirm <text> | dialog result"),
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (args, argc);
        crate::println!("dialog: aarch64 only");
    }
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
fn bi_wm(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    cmd_wm(args, argc, out);
    0
}

#[cfg(target_arch = "x86_64")]
fn bi_wm_2(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    out.puts("Window manager not available on x86_64.\r\n");
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_wmconfig(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(target_arch = "aarch64")]
    crate::wm::config::shell_command(&args[..argc]);
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_theme(ctx: &Ctx) -> i32 {
    let argc = ctx.args.len();
    let out = ctx.out;

    #[cfg(target_arch = "aarch64")]
    {
        if argc >= 2 {
            crate::wm::theme::toggle();
        } else {
            out.puts(&alloc::format!(
                "theme: {} (run 'theme toggle' to switch)\r\n",
                crate::wm::theme::current_name()
            ));
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_wallpaper(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    #[cfg(target_arch = "aarch64")]
    {
        out.puts(&alloc::format!(
            "{}\r\n",
            crate::wm::wallpaper::shell_command(&args[..argc])
        ));
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_resolution(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    #[cfg(target_arch = "aarch64")]
    {
        let (w, h) = if argc >= 3 {
            (
                args[1].parse::<u32>().unwrap_or(0),
                args[2].parse::<u32>().unwrap_or(0),
            )
        } else {
            (0, 0)
        };
        const MIN_W: u32 = 640;
        const MIN_H: u32 = 480;
        const MAX_W: u32 = 2560;
        const MAX_H: u32 = 1600;
        if w < MIN_W || h < MIN_H || w > MAX_W || h > MAX_H {
            out.puts(&alloc::format!(
                "usage: resolution <{}-{}> <{}-{}>\r\n",
                MIN_W,
                MAX_W,
                MIN_H,
                MAX_H
            ));
            return 0;
        }
        match crate::wm::display_change::apply_mode(w, h) {
            Ok(info) => {
                out.puts(&alloc::format!(
                    "resolution: now {}x{}\r\n",
                    info.width,
                    info.height
                ));
            }
            Err(e) => out.puts(&alloc::format!("resolution: failed: {:?}\r\n", e)),
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_wins(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    #[cfg(target_arch = "aarch64")]
    {
        let count = crate::wm::window::count();
        out.puts(&alloc::format!(
            "wins: {} windows (focused id={})\r\n",
            count,
            crate::wm::window::focused_id()
        ));
        for id in 1..=crate::wm::window::max_id() {
            if crate::wm::window::exists(id) {
                if let Some((x, y, w, h)) = crate::wm::window::get_info(id) {
                    let state = if crate::wm::window::is_minimized(id) {
                        " [minimized]"
                    } else {
                        ""
                    };
                    out.puts(&alloc::format!(
                        "wins: id={} '{}' at ({},{}) {}x{}{}\r\n",
                        id,
                        crate::wm::window::get_title(id),
                        x,
                        y,
                        w,
                        h,
                        state
                    ));
                }
            }
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_accent(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(target_arch = "aarch64")]
    {
        if argc >= 2 {
            if args[1] == "next" {
                crate::wm::theme::cycle_accent_name();
                crate::println!("accent: {:#010x}", crate::wm::theme::accent_color());
            } else if crate::wm::theme::set_accent_name(args[1]) {
                crate::println!("accent: {} set", args[1]);
            } else {
                crate::println!("accent: unknown '{}'", args[1]);
            }
        } else {
            crate::println!(
                "accent: {:#010x} (try next or a preset name)",
                crate::wm::theme::accent_color()
            );
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_rclick(ctx: &Ctx) -> i32 {
    let args = ctx.args;

    // The emulator can only inject left clicks; this stands in for a
    // right-button press at the given screen position.
    let x = args.get(1).and_then(|a| a.parse::<u32>().ok());
    let y = args.get(2).and_then(|a| a.parse::<u32>().ok());
    match (x, y) {
        (Some(x), Some(y)) => {
            #[cfg(target_arch = "aarch64")]
            crate::wm::event_router::route_right_press(x, y);
            crate::println!("rclick: {} {}", x, y);
            0
        }
        _ => {
            crate::println!("rclick: usage: rclick <x> <y>");
            1
        }
    }
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_gkey(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    {
        if argc >= 2 {
            // Route as if typed: chars, or special names enter/back
            let arg = args[1];
            if arg == "enter" {
                crate::wm::gui_shell::handle_key(0x1C, None);
            } else if arg == "back" {
                crate::wm::gui_shell::handle_key(0x0E, None);
            } else {
                let c = arg.chars().next().unwrap_or(' ');
                crate::wm::gui_shell::handle_key(0x04, Some(c));
            }
            crate::println!("gkey: fed '{}'", arg);
        }
    }
    0
}

fn bi_alttab(_ctx: &Ctx) -> i32 {
    #[cfg(target_arch = "aarch64")]
    {
        if !crate::wm::alt_tab::is_visible() {
            crate::wm::alt_tab::open();
            crate::println!("alttab: switcher open");
        } else {
            crate::wm::alt_tab::close(true);
            crate::println!("alttab: switcher closed, focused");
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_tray(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(target_arch = "aarch64")]
    {
        use crate::wm::tray_popups::PopupKind;
        let kind = match argc {
            2 => match args[1] {
                "clock" => PopupKind::Clock,
                "network" => PopupKind::Network,
                "volume" => PopupKind::Volume,
                "battery" => PopupKind::Battery,
                "close" => PopupKind::None,
                _ => PopupKind::Clock,
            },
            _ => PopupKind::None,
        };
        if kind == PopupKind::None {
            crate::wm::tray_popups::close();
            crate::println!("tray: closed");
        } else {
            crate::wm::tray_popups::open(kind);
            crate::println!("tray: opened");
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_notify(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(target_arch = "aarch64")]
    {
        let title = if argc >= 2 { args[1] } else { "Test" };
        let body = if argc >= 3 {
            args[2]
        } else {
            "Notification from the shell"
        };
        crate::wm::notifications::info(title, body);
        crate::println!("notify: posted '{}'", title);
    }
    #[cfg(not(target_arch = "aarch64"))]
    crate::println!("notify: aarch64 only");
    0
}

fn bi_app(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    if argc >= 2 {
        if crate::wm::start_menu::launch_by_name(args[1]) {
            crate::println!("app: launched {}", args[1]);
        } else {
            crate::println!("app: no such app: {}", args[1]);
        }
    } else {
        crate::println!("app: usage: app <name> (terminal|files|editor|calculator|...)");
    }
    0
}

fn bi_dialog(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    cmd_dialog(args, argc);
    0
}

fn bi_taskbar(_ctx: &Ctx) -> i32 {
    #[cfg(target_arch = "aarch64")]
    crate::wm::panel::describe();
    0
}

fn bi_menu(_ctx: &Ctx) -> i32 {
    #[cfg(target_arch = "aarch64")]
    {
        crate::wm::start_menu::toggle();
        let state = if crate::wm::start_menu::is_open() {
            "open"
        } else {
            "closed"
        };
        crate::println!("menu: {}", state);
    }
    #[cfg(not(target_arch = "aarch64"))]
    crate::println!("menu: aarch64 only");
    0
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
fn bi_panel(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    cmd_panel(args, argc);
    0
}

#[cfg(target_arch = "x86_64")]
fn bi_panel_2(_ctx: &Ctx) -> i32 {
    Uart10::puts("Panel not available on x86_64.\r\n");
    0
}

/// `frametimes [reset]`: percentiles of the desktop's frame timing.
fn cmd_frametimes(args: &[&str], argc: usize, out: &ShellOut) -> i32 {
    use crate::wm::frame_probe;
    if argc >= 2 && args[1] == "reset" {
        frame_probe::reset();
        return 0;
    }
    let report = frame_probe::report();
    let (interval, work) = (report.interval, report.work);
    out.puts(&alloc::format!(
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
