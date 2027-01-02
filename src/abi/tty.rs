//! Group 5: TTY/PTY subsystem (`termios`, line discipline, `winsize`).

use super::types::{Termios, Winsize};

/// Common TTY `ioctl` request numbers on Linux arm64.
pub const TCGETS: u64 = 0x5401;
pub const TCSETS: u64 = 0x5402;
pub const TIOCGPGRP: u64 = 0x540F;
pub const TIOCSPGRP: u64 = 0x5410;
pub const TIOCGWINSZ: u64 = 0x5413;
pub const TIOCSWINSZ: u64 = 0x5414;

/// `c_lflag` bits.
pub const ISIG: u32 = 0o000_001;
pub const ICANON: u32 = 0o000_002;
pub const ECHO: u32 = 0o000_010;
pub const ECHOE: u32 = 0o000_020;
pub const ECHOK: u32 = 0o000_040;

/// Default canonical `termios` for a newly opened PTY slave.
#[must_use]
pub fn default_termios() -> Termios {
    Termios {
        c_lflag: ISIG | ICANON | ECHO | ECHOE | ECHOK,
        c_ispeed: 38_400,
        c_ospeed: 38_400,
        ..Termios::default()
    }
}

/// Default terminal window size (80x24).
#[must_use]
pub const fn default_winsize() -> Winsize {
    Winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// Check whether `termios` is in canonical (line-buffered) mode.
#[must_use]
pub const fn is_canonical(t: &Termios) -> bool {
    t.c_lflag & ICANON != 0
}
