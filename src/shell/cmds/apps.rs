//! Shell commands: apps.

use crate::shell::prelude::*;

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    Builtin {
        names: &["clip"],
        run: bi_clip,
        io: Io::Writes,
    },
    Builtin {
        names: &["term"],
        run: bi_term,
        io: Io::Writes,
    },
    Builtin {
        names: &["scrollpos"],
        run: bi_scrollpos,
        io: Io::Writes,
    },
    Builtin {
        names: &["helpapp"],
        run: bi_helpapp,
        io: Io::Console,
    },
    Builtin {
        names: &["browser"],
        run: bi_browser,
        io: Io::Console,
    },
    Builtin {
        names: &["browsecmd"],
        run: bi_browsecmd,
        io: Io::Console,
    },
    Builtin {
        names: &["image"],
        run: bi_image,
        io: Io::Console,
    },
    Builtin {
        names: &["bookmark"],
        run: bi_bookmark,
        io: Io::Console,
    },
    Builtin {
        names: &["fm"],
        run: bi_fm,
        io: Io::Console,
    },
    Builtin {
        names: &["deskicons"],
        run: bi_deskicons,
        io: Io::Console,
    },
    Builtin {
        names: &["iconsel"],
        run: bi_iconsel,
        io: Io::Console,
    },
    Builtin {
        names: &["store"],
        run: bi_store,
        io: Io::Console,
    },
    Builtin {
        names: &["settings"],
        run: bi_settings,
        io: Io::Console,
    },
    Builtin {
        names: &["clock"],
        run: bi_clock,
        io: Io::Console,
    },
    Builtin {
        names: &["notes"],
        run: bi_notes,
        io: Io::Console,
    },
    Builtin {
        names: &["edit"],
        run: bi_edit,
        io: Io::Console,
    },
    Builtin {
        names: &["calc"],
        run: bi_calc,
        io: Io::Console,
    },
];

/// `clock [tab <name>|start|stop|reset|timer <secs>|status]`: drive the Clock app from serial.
#[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
pub(in crate::shell) fn cmd_clock(args: &[&str], argc: usize) {
    use crate::apps::clock;
    if argc == 1 {
        clock::open_window();
        crate::println!("{}", clock::status_line());
        return;
    }
    match args[1] {
        "tab" if argc >= 3 => clock_select_tab(args[2]),
        "start" => clock::stopwatch_start(),
        "stop" => clock::stopwatch_stop(),
        "reset" => clock::stopwatch_reset(),
        "timer" if argc >= 3 => clock_start_timer(args[2]),
        "status" => crate::println!("{}", clock::status_line()),
        _ => {}
    }
}

/// `clock tab <name>`: unknown names leave the current tab in place.
#[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
pub(in crate::shell) fn clock_select_tab(name: &str) {
    use crate::apps::clock::{set_tab, Tab};
    match name {
        "clock" => set_tab(Tab::Clock),
        "stopwatch" => set_tab(Tab::Stopwatch),
        "timer" => set_tab(Tab::Timer),
        _ => {}
    }
}

/// `clock timer <secs>`: show the Timer tab and start a countdown if `secs` parses.
#[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
pub(in crate::shell) fn clock_start_timer(secs: &str) {
    use crate::apps::clock::{set_tab, timer_set, Tab};
    set_tab(Tab::Timer);
    if let Ok(secs) = secs.parse::<u64>() {
        timer_set(secs);
    }
}

#[cfg(feature = "qemu_raspi5b")]
/// `clip set <text…>`: the rest of the line, single-spaced, becomes the clipboard text.
pub(in crate::shell) fn clip_set(args: &[&str], argc: usize, out: &ShellOut) {
    if argc < 3 {
        out.puts("clip: usage: clip set <text>\r\n");
        return;
    }
    crate::wm::clipboard::set_text(&args[2..argc].join(" "));
}

#[cfg(feature = "qemu_raspi5b")]
/// `clip <set|get|gen>`: guest diagnostic for the system-wide clipboard.
///
/// - `clip set <text…>` stores the rest of the line as the clipboard text.
/// - `clip get` prints `clip: <text>` or `clip: (empty)`.
/// - `clip gen` prints `clip: gen=<n>`.
pub(in crate::shell) fn cmd_clip(args: &[&str], argc: usize, out: &ShellOut) -> i32 {
    if argc < 2 {
        out.puts("clip: usage: clip set <text> | clip get | clip gen\r\n");
        return 0;
    }
    if args[1] == "set" {
        clip_set(args, argc, out);
        return 0;
    }
    if args[1] == "get" {
        match crate::wm::clipboard::text() {
            Some(t) if !t.is_empty() => out.puts(&alloc::format!("clip: {}\r\n", t)),
            _ => out.puts("clip: (empty)\r\n"),
        }
        return 0;
    }
    if args[1] == "gen" {
        out.puts(&alloc::format!(
            "clip: gen={}\r\n",
            crate::wm::clipboard::generation()
        ));
        return 0;
    }
    out.puts("clip: usage: clip set <text> | clip get | clip gen\r\n");
    0
}

#[cfg(feature = "qemu_raspi5b")]
/// `term last`: print the last non-empty output line of the focused Terminal.
pub(in crate::shell) fn cmd_term(args: &[&str], argc: usize, out: &ShellOut) -> i32 {
    if argc < 2 || args[1] != "last" {
        out.puts("term: usage: term last\r\n");
        return 0;
    }
    match crate::apps::terminal::get_terminal().last_output_line() {
        Some(line) => out.puts(&alloc::format!("term: {}\r\n", line)),
        None => out.puts("term: (empty)\r\n"),
    }
    0
}

/// `edit <path>`: open the path in the graphical editor.
#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
pub(in crate::shell) fn cmd_edit(args: &[&str], argc: usize) -> i32 {
    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    {
        if argc >= 2 {
            match crate::apps::editor::open_file(args[1]) {
                Ok(id) => crate::println!("edit: opened {} (win {})", args[1], id),
                Err(err) => crate::println!("edit: {}: {}", args[1], err),
            }
        } else {
            crate::println!("edit: usage: edit <path>");
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_clip(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    {
        cmd_clip(args, argc, out)
    }
    #[cfg(not(all(target_arch = "aarch64", feature = "qemu_raspi5b")))]
    {
        out.puts("clip: not available on this build\r\n");
        0
    }
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_term(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    {
        cmd_term(args, argc, out)
    }
    #[cfg(not(all(target_arch = "aarch64", feature = "qemu_raspi5b")))]
    {
        out.puts("term: not available on this build\r\n");
        0
    }
}

fn bi_scrollpos(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    let app = if argc > 1 { args[1] } else { "" };
    match crate::wm::scrollpos::offset_for(app) {
        Some(offset) => out.puts(&alloc::format!("scrollpos: {app} {offset}\r\n")),
        None => out.puts(&alloc::format!("scrollpos: {app} closed\r\n")),
    }
    0
}

fn bi_helpapp(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    let index = if argc >= 2 {
        args[1].parse::<usize>().unwrap_or(0)
    } else {
        0
    };
    let count = crate::apps::help::topic_count();
    let index = index.min(count.saturating_sub(1));
    let _ = crate::apps::help::open_and_select(index);
    let topic = crate::apps::help::topic_at(index).unwrap_or(&crate::apps::help::EMPTY_TOPIC);
    out.puts(&alloc::format!(
        "helpapp: topic {} {} blocks={}\r\n",
        index,
        topic.title,
        crate::apps::help::block_count(topic)
    ));
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_browser(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    {
        if argc >= 2 {
            let id = crate::apps::browser::open(args[1]);
            out.puts(&alloc::format!(
                "browser: opened {} (win {})\r\n",
                args[1],
                id
            ));
        } else {
            out.puts("browser: usage: browser <url>\r\n");
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_browsecmd(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    {
        if argc >= 2 {
            match args[1] {
                "back" => {
                    unsafe {
                        crate::apps::browser::INSTANCE.as_mut().map(|b| b.back());
                    };
                }
                "fwd" => {
                    unsafe {
                        crate::apps::browser::INSTANCE.as_mut().map(|b| b.forward());
                    };
                }
                "down" => crate::apps::browser::scroll(true),
                "up" => crate::apps::browser::scroll(false),
                _ => {}
            }
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_image(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    {
        if argc >= 2 {
            match crate::apps::image_viewer::open_image(args[1]) {
                Ok(()) => crate::println!("image: loaded {}", args[1]),
                Err(e) => crate::println!("image: {}: {}", args[1], e),
            }
        } else {
            crate::println!("image: usage: image <bmp-path>");
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_bookmark(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    {
        crate::apps::browser::init();
        if argc >= 2 && args[1] == "toggle" {
            crate::apps::browser::toggle_bookmark();
        }
        crate::println!(
            "bookmark: {} bookmarks",
            crate::apps::browser::bookmark_count()
        );
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_fm(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    crate::apps::files::diag::run(&args[1..argc]);
    0
}

fn bi_deskicons(_ctx: &Ctx) -> i32 {
    #[cfg(target_arch = "aarch64")]
    for line in crate::wm::desktop_icons::describe() {
        crate::println!("deskicon {}", line);
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_iconsel(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(target_arch = "aarch64")]
    {
        if argc >= 2 {
            match args[1].parse::<usize>() {
                Ok(n) => {
                    crate::wm::desktop_icons::select(Some(n));
                    crate::println!("iconsel: {}", n);
                }
                Err(_) => {
                    crate::wm::desktop_icons::select(None);
                    crate::println!("iconsel: cleared");
                }
            }
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_store(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    {
        if argc >= 2 && args[1] == "state" {
            crate::println!("{}", crate::apps::app_store::describe());
        } else if argc >= 2 && args[1] == "search-focus" {
            crate::apps::app_store::state::controls().focus =
                crate::apps::app_store::actions::Action::Search.key();
            crate::println!("store: search field focused");
        } else {
            let id = crate::apps::app_store::open_window();
            crate::println!("store: window {}", id);
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_settings(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    {
        if argc >= 2 && args[1] == "next" {
            crate::apps::settings::cycle_page();
            crate::println!("settings: page cycled");
        } else if let Some(page) = args
            .get(1)
            .filter(|_| argc >= 2)
            .and_then(|name| crate::apps::settings::Page::from_name(name))
        {
            let id = crate::apps::settings::open_page(page);
            crate::println!("settings: window {} on {}", id, page.name());
        } else {
            let id = crate::apps::settings::open_window();
            crate::println!("settings: window {}", id);
        }
    }
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_clock(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    cmd_clock(args, argc);
    0
}

#[cfg_attr(not(feature = "qemu_raspi5b"), allow(unused_variables))]
fn bi_notes(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();

    #[cfg(all(target_arch = "aarch64", feature = "qemu_raspi5b"))]
    {
        match argc {
            1 => {
                crate::apps::notes::init();
                let id = crate::wm::window::find_by_title("Notes").unwrap_or_else(|| {
                    crate::wm::window::create(260, 140, 700, 480, "Notes").unwrap_or(0)
                });
                crate::println!(
                    "notes: {} notes (win {})",
                    crate::apps::notes::note_count(),
                    id
                );
            }
            _ => match args[1] {
                "new" => {
                    crate::apps::notes::init();
                    crate::apps::notes::new_note();
                    crate::println!("notes: created");
                }
                "type" if argc >= 3 => {
                    crate::apps::notes::init();
                    crate::apps::notes::type_char(args[2].chars().next().unwrap_or(' '));
                    crate::println!("notes: typed");
                }
                _ => {}
            },
        }
    }
    0
}

fn bi_edit(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_edit(args, argc)
}

fn bi_calc(_ctx: &Ctx) -> i32 {
    crate::println!(
        "Calculator state: display={}",
        crate::apps::calculator::display_text()
    );
    0
}
