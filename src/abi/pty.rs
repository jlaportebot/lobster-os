//! Real PTY master/slave pair with canonical/raw line discipline and echo.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use super::errno::Errno;
use super::tty::{default_termios, default_winsize, is_canonical, ECHO};
use super::types::{Termios, Winsize};

/// State for a single pseudo-terminal pair (`/dev/ptmx` <-> `/dev/pts/N`).
pub struct PtyPair {
    termios: Termios,
    winsize: Winsize,
    line_buf: Vec<u8>,
    slave_rx: VecDeque<u8>,
    master_rx: VecDeque<u8>,
}

impl PtyPair {
    /// Create a new PTY pair with default canonical `termios` and 80x24 winsize.
    #[must_use]
    pub fn new() -> Self {
        Self {
            termios: default_termios(),
            winsize: default_winsize(),
            line_buf: Vec::new(),
            slave_rx: VecDeque::new(),
            master_rx: VecDeque::new(),
        }
    }

    /// Get current `termios` settings.
    #[must_use]
    pub const fn termios(&self) -> &Termios {
        &self.termios
    }

    /// Replace `termios` settings.
    pub fn set_termios(&mut self, termios: Termios) {
        self.termios = termios;
    }

    /// Get current window size (`TIOCGWINSZ`).
    #[must_use]
    pub const fn winsize(&self) -> Winsize {
        self.winsize
    }

    /// Update window size (`TIOCSWINSZ`). Returns `true` if `SIGWINCH` should fire.
    pub fn set_winsize(&mut self, next: Winsize) -> bool {
        let changed = self.winsize.ws_row != next.ws_row || self.winsize.ws_col != next.ws_col;
        self.winsize = next;
        changed
    }

    /// Write bytes from the PTY master side into the slave input discipline.
    pub fn master_write(&mut self, data: &[u8]) -> usize {
        for &byte in data {
            self.process_input_byte(byte);
        }
        data.len()
    }

    fn process_input_byte(&mut self, byte: u8) {
        let echo = self.termios.c_lflag & ECHO != 0;
        if !is_canonical(&self.termios) {
            self.slave_rx.push_back(byte);
            if echo {
                self.master_rx.push_back(byte);
            }
            return;
        }
        if byte == b'\x7f' || byte == b'\x08' {
            let _ = self.line_buf.pop();
            return;
        }
        self.line_buf.push(byte);
        if echo {
            self.master_rx.push_back(byte);
        }
        if byte == b'\n' {
            for b in self.line_buf.drain(..) {
                self.slave_rx.push_back(b);
            }
        }
    }

    /// Read processed input from the slave side.
    pub fn slave_read(&mut self, out: &mut [u8]) -> usize {
        drain_queue(&mut self.slave_rx, out)
    }

    /// Write output from the slave side back to the master.
    pub fn slave_write(&mut self, data: &[u8]) -> usize {
        for &b in data {
            self.master_rx.push_back(b);
        }
        data.len()
    }

    /// Read output/echo bytes from the master side.
    pub fn master_read(&mut self, out: &mut [u8]) -> usize {
        drain_queue(&mut self.master_rx, out)
    }
}

impl Default for PtyPair {
    fn default() -> Self {
        Self::new()
    }
}

fn drain_queue(q: &mut VecDeque<u8>, out: &mut [u8]) -> usize {
    let mut n = 0;
    while n < out.len() {
        let Some(b) = q.pop_front() else {
            break;
        };
        out[n] = b;
        n += 1;
    }
    n
}

/// Simple stateless character-device read helper for `/dev/null`, `/dev/zero`, `/dev/full`.
pub fn chardev_read(dev_name: &str, out: &mut [u8]) -> Result<usize, Errno> {
    match dev_name {
        "null" => Ok(0),
        "zero" | "full" => {
            out.fill(0);
            Ok(out.len())
        }
        _ => Err(Errno::ENODEV),
    }
}

/// Simple stateless character-device write helper for `/dev/null`, `/dev/zero`, `/dev/full`.
pub fn chardev_write(dev_name: &str, data: &[u8]) -> Result<usize, Errno> {
    match dev_name {
        "null" | "zero" => Ok(data.len()),
        "full" => Err(Errno::ENOSPC),
        _ => Err(Errno::ENODEV),
    }
}
