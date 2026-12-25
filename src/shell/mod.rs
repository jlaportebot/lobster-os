//! The LobsterOS shell: the serial console and the Terminal window share it.

mod cmds;
mod env;
mod exec;
pub mod foreground;
pub mod history;
mod path;
mod prelude;
mod redirect;
mod table;

use crate::cmdline::{self, MAX_CMD_LEN};
use crate::drivers::serial_input;
use crate::drivers::uart::Uart10;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use env::{env_export, env_get, env_set, env_unset, ENV_COUNT, ENV_TABLE};
pub use path::{cwd, set_cwd};
use path::{normalize_path, resolve_path};

/// Whether `name` is a builtin; the Help app checks its table with it.
#[cfg(test)]
pub(crate) fn is_command(name: &str) -> bool {
    table::find(name).is_some()
}

/// Set by the line parser when a command ends with `&` (background).
/// The command handler consumes it (run spawns sliced; others ignore).
static BG_PENDING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Maximum environment variables
const MAX_ENV: usize = 32;

/// Maximum name/value length for env vars
const MAX_ENV_NAME: usize = 16;

/// A value comes from a command line, so any value a line can hold fits.
const MAX_ENV_VALUE: usize = MAX_CMD_LEN;

/// Longest working directory path in bytes.
const MAX_CWD_LEN: usize = 255;

/// Set when a line was refused: what was typed or pasted behind it must not
/// run.
static LINE_REFUSED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Note that the current line was refused.
fn refuse_line() {
    LINE_REFUSED.store(true, core::sync::atomic::Ordering::Relaxed);
}

/// Whether the last line was refused; consumes the flag.
fn take_refused() -> bool {
    LINE_REFUSED.swap(false, core::sync::atomic::Ordering::Relaxed)
}

/// Whether the command asks for a password or token.
fn reads_secret(args: &[&str]) -> bool {
    matches!(
        args,
        ["login" | "su" | "passwd", ..] | ["gh", "auth", "login", ..]
    )
}

/// Why the command cannot run from the Terminal window, if it reads the
/// keyboard. `is_piped`: its input comes from the command before it.
fn keyboard_use(args: &[&str], is_piped: bool) -> Option<&'static str> {
    if reads_secret(args) {
        return Some("a secret can only be typed on the serial console; run it there");
    }
    match args.first() {
        Some(&("vi" | "ed" | "nano" | "code")) => Some(
            "this line editor reads only the serial console; here use the graphical editor: edit FILE",
        ),
        Some(&("python" | "python3")) if args.len() == 1 => Some(
            "the Python prompt reads only the serial console; run it there",
        ),
        Some(&"tee") if !is_piped => Some(
            "typed input works only on the serial console; pipe into it, or use: edit FILE",
        ),
        _ => None,
    }
}

/// The serial console is the only keyboard a command can read. From the
/// Terminal window, refuse a command that would wait for it: the desktop would
/// freeze, and what is typed or pasted next would run as commands.
fn refused_in_terminal(args: &[&str], is_piped: bool) -> bool {
    if !foreground::is_gui_executing() {
        return false;
    }
    let Some(reason) = keyboard_use(args, is_piped) else {
        return false;
    };
    Uart10::puts(&alloc::format!("{}: {reason}\r\n", args[0]));
    refuse_line();
    true
}

// ═══════════════════════════════════════════════
// Integer-to-string helpers (no_std, no alloc)
// ═══════════════════════════════════════════════

/// Initialize and run the shell (never returns)
/// If `pty_slave_fd` is Some, use it for I/O instead of UART
pub fn run() -> ! {
    run_with_pty(None);
}

/// Run shell with PTY slave fd for I/O
pub fn run_with_pty(pty_slave_fd: Option<usize>) -> ! {
    // Enable serial input with UART RX interrupts
    unsafe {
        serial_input::init();
    }

    // Print welcome banner
    print_banner();

    // Main shell loop
    loop {
        // Print prompt
        print_prompt(pty_slave_fd);

        // Wait for a complete line
        loop {
            // Check if a line is available
            let mut line_buf = [0u8; MAX_CMD_LEN];
            let len = if let Some(fd) = pty_slave_fd {
                // Read from PTY slave
                read_line_from_pty(fd, &mut line_buf)
            } else {
                // Read from UART
                serial_input::read_line(&mut line_buf)
            };

            if len > 0 {
                // Convert to str
                let cmd_str = core::str::from_utf8(&line_buf[..len]).unwrap_or("");

                // Execute the command
                execute_command(cmd_str.trim());
                break;
            }

            // No line yet — yield CPU or WFE
            crate::arch::cpu::wfe();
        }
    }
}

/// Poll the shell once (non-blocking). Called from the cooperative main loop.
/// Returns true if a command was executed.
pub fn poll() -> bool {
    foreground::poll();
    // On QEMU, the UART RX interrupt (SPI 121) doesn't fire reliably.
    // Poll the UART directly for input bytes instead.
    // One line at a time: what follows it stays in the FIFO until the next call.
    serial_input::take_input(crate::drivers::uart::Uart10::read_byte_nb);

    let mut line_buf = [0u8; MAX_CMD_LEN];
    // has_line() distinguishes "no complete line yet" from "an empty line
    // was submitted" — the latter must still reprint the prompt.
    if !serial_input::has_line() {
        return false;
    }
    let len = serial_input::read_line(&mut line_buf);
    {
        let cmd_str = core::str::from_utf8(&line_buf[..len]).unwrap_or("");
        execute_command(cmd_str.trim());
        if take_refused() {
            serial_input::discard_waiting_input();
        }
        // A foreground job owns the terminal until it ends; its exit
        // brings the prompt back (foreground::poll).
        if !foreground::holds_prompt() {
            Uart10::puts(&build_prompt());
        }
    }
    true
}

/// Prompt text for the GUI Terminal (same format as the serial shell).
pub fn gui_prompt() -> alloc::string::String {
    build_prompt()
}

/// Build a dynamic prompt that shows CWD (like a real shell)
fn build_prompt() -> alloc::string::String {
    let dir = cwd();
    let short_dir = if dir == "/" {
        "/"
    } else {
        // Show last component for brevity, full path if short enough
        if dir.len() <= 20 {
            dir
        } else if let Some(idx) = dir.rfind('/') {
            &dir[idx..]
        } else {
            dir
        }
    };
    alloc::format!("lobster:{}# ", short_dir)
}

fn print_prompt(pty_slave_fd: Option<usize>) {
    let prompt = build_prompt();
    if let Some(fd) = pty_slave_fd {
        print_to_pty(fd, &prompt);
    } else {
        Uart10::puts(&prompt);
    }
}

/// Print to PTY slave fd
fn print_to_pty(fd: usize, text: &str) {
    use crate::ipc::pty_slave_write;
    let bytes = text.as_bytes();
    let mut written = 0;
    while written < bytes.len() {
        let n = pty_slave_write(fd, &bytes[written..]);
        if n == 0 {
            break;
        }
        written += n;
    }
}

/// Read a line from PTY slave
fn read_line_from_pty(fd: usize, buf: &mut [u8]) -> usize {
    use crate::ipc::pty_slave_read;
    pty_slave_read(fd, buf)
}

/// Print the welcome banner
pub fn print_banner() {
    Uart10::puts("\r\n");
    Uart10::puts("  +======================================+\r\n");
    Uart10::puts("  |       LobsterOS v0.2.0               |\r\n");
    Uart10::puts("  |   AArch64 Bare-Metal Operating System |\r\n");
    Uart10::puts("  |        Raspberry Pi 5 / BCM2712       |\r\n");
    Uart10::puts("  +======================================+\r\n");
    Uart10::puts("\r\n");
    Uart10::puts("Type 'help' for a list of commands.\r\n\r\n");
}

/// Print the initial shell prompt (called once after banner)
pub fn print_initial_prompt() {
    let prompt = build_prompt();
    Uart10::puts(&prompt);
}

/// Parse and execute a command string (advanced: pipes, redirects, env vars)
/// Public GUI entry: execute a command line from the GUI shell input.
/// Output flows through println! (UART), which mirrors into the terminal
/// window's VT screen.
/// Returns false if the line was refused.
pub fn execute_for_gui(line: &str) -> bool {
    foreground::set_gui_executing(true);
    execute_command(line);
    foreground::set_gui_executing(false);
    !take_refused()
}

fn execute_command(line: &str) {
    if let Err(why) = run_line(line) {
        Uart10::puts(&alloc::format!("{why}; nothing was run\r\n"));
        set_last_exit_code(1);
        refuse_line();
    }
}

/// Parse, check and run one line.
///
/// # Errors
/// Why it was refused; a line that does not parse or asks for something the
/// shell cannot do runs nothing at all.
fn run_line(line: &str) -> Result<(), String> {
    let list = cmdline::parse(line).map_err(|err| err.to_string())?;
    if list.is_empty() {
        return Ok(());
    }
    if let Some(why) = exec::check(&list) {
        return Err(why);
    }
    if !history::takes_secret(line) && !is_refused_line(&list) {
        history::record(line);
    }
    exec::run(&list)
}

/// Whether the Terminal will refuse a command of this line.
fn is_refused_line(list: &[cmdline::Pipeline]) -> bool {
    let is_refused = |(at, command): (usize, &cmdline::Command)| {
        let words: Vec<&str> = command.words.iter().filter_map(exec::literal).collect();
        keyboard_use(&words, at > 0).is_some()
    };
    foreground::is_gui_executing()
        && list
            .iter()
            .any(|p| p.commands.iter().enumerate().any(is_refused))
}

/// Publish whether the pipeline about to run ended with `&`, so that `run`
/// can consume it; always stored so an earlier line's flag never reaches it.
fn set_background(on: bool) {
    BG_PENDING.store(on, core::sync::atomic::Ordering::Relaxed);
}

/// Last command exit status (`$?`).
static LAST_EXIT_CODE: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);

/// Record an exit status as `$?`.
fn set_last_exit_code(code: i32) {
    LAST_EXIT_CODE.store(code, core::sync::atomic::Ordering::Relaxed);
}

fn last_exit_code() -> i32 {
    LAST_EXIT_CODE.load(core::sync::atomic::Ordering::Relaxed)
}

/// Parse a hex or decimal u64 from a string
fn parse_u64(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }

    if s.starts_with("0x") || s.starts_with("0X") {
        // Hex
        let hex_str = &s[2..];
        let mut result: u64 = 0;
        for c in hex_str.chars() {
            result = result.checked_mul(16)?;
            match c {
                '0'..='9' => result += c as u64 - '0' as u64,
                'a'..='f' => result += c as u64 - 'a' as u64 + 10,
                'A'..='F' => result += c as u64 - 'A' as u64 + 10,
                _ => return None,
            }
        }
        Some(result)
    } else {
        // Decimal
        let mut result: u64 = 0;
        for c in s.chars() {
            result = result.checked_mul(10)?;
            match c {
                '0'..='9' => result += c as u64 - '0' as u64,
                _ => return None,
            }
        }
        Some(result)
    }
}

/// Simple u32 parser for shell args
fn parse_u32(s: &str) -> Option<u32> {
    let mut val: u32 = 0;
    let mut any = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            if val > (u32::MAX - (c as u32 - '0' as u32)) / 10 {
                return None;
            }
            val = val * 10 + (c as u32 - '0' as u32);
            any = true;
        } else {
            return None;
        }
    }
    if any {
        Some(val)
    } else {
        None
    }
}

/// Parse usize from string
fn parse_usize(s: &str) -> Option<usize> {
    let mut result: usize = 0;
    for c in s.chars() {
        let d = c.to_digit(10)?;
        result = result.checked_mul(10)?.checked_add(d as usize)?;
    }
    Some(result)
}
