//! Console lines being typed and waiting for the shell.

use super::{LineError, MAX_CMD_LEN};

/// A console line being assembled byte by byte. Bytes past the limit are
/// counted, not kept, so the whole line is refused at Enter.
pub struct SerialLine {
    bytes: [u8; MAX_CMD_LEN],
    len: usize,
    excess: usize,
    /// A byte of the line was not ASCII.
    not_ascii: bool,
}

impl SerialLine {
    /// An empty line.
    pub const fn new() -> Self {
        Self {
            bytes: [0; MAX_CMD_LEN],
            len: 0,
            excess: 0,
            not_ascii: false,
        }
    }

    /// Add a byte; false when the line is full and it was not kept.
    pub fn push(&mut self, byte: u8) -> bool {
        if self.len == MAX_CMD_LEN {
            self.excess += 1;
            return false;
        }
        self.bytes[self.len] = byte;
        self.len += 1;
        true
    }

    /// Note a byte the line cannot hold: the line will be refused rather
    /// than run without it.
    pub fn reject(&mut self) {
        self.not_ascii = true;
    }

    /// Whether [`SerialLine::finish`] would refuse the line.
    pub fn is_refused(&self) -> bool {
        self.not_ascii || self.excess > 0
    }

    /// Remove the last byte; true if it was a kept one, so it is on screen.
    pub fn backspace(&mut self) -> bool {
        if self.excess > 0 {
            self.excess -= 1;
            return false;
        }
        let had_byte = self.len > 0;
        self.len = self.len.saturating_sub(1);
        had_byte
    }

    /// Discard the line and return how many bytes were on screen.
    pub fn clear(&mut self) -> usize {
        self.excess = 0;
        self.not_ascii = false;
        core::mem::take(&mut self.len)
    }

    /// The bytes kept so far.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    /// The finished line; the buffer is empty afterwards.
    ///
    /// # Errors
    /// [`LineError::TooLong`] or [`LineError::NotAscii`] when bytes had to
    /// be left out.
    pub fn finish(&mut self) -> Result<&[u8], LineError> {
        let (excess, not_ascii) = (self.excess, self.not_ascii);
        let len = self.clear();
        if not_ascii {
            return Err(LineError::NotAscii);
        }
        if excess > 0 {
            return Err(LineError::TooLong(len + excess));
        }
        Ok(&self.bytes[..len])
    }
}

impl Default for SerialLine {
    fn default() -> Self {
        Self::new()
    }
}

/// Completed console lines that can wait for the shell.
pub const LINE_QUEUE_DEPTH: usize = 4;

/// A bounded first-in, first-out queue of completed console lines.
pub struct LineQueue {
    lines: [[u8; MAX_CMD_LEN]; LINE_QUEUE_DEPTH],
    lens: [usize; LINE_QUEUE_DEPTH],
    head: usize,
    count: usize,
}

impl LineQueue {
    /// Drop every queued line and zero the bytes (they may hold a password),
    /// in place: a new queue by value would be 4 KiB of stack.
    pub fn wipe(&mut self) {
        for line in &mut self.lines {
            line.fill(0);
        }
        self.lens = [0; LINE_QUEUE_DEPTH];
        self.head = 0;
        self.count = 0;
    }

    /// An empty queue.
    pub const fn new() -> Self {
        Self {
            lines: [[0; MAX_CMD_LEN]; LINE_QUEUE_DEPTH],
            lens: [0; LINE_QUEUE_DEPTH],
            head: 0,
            count: 0,
        }
    }

    /// Whether no line is waiting.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Whether another line has nowhere to go; the reader then stops.
    pub fn is_full(&self) -> bool {
        self.count == LINE_QUEUE_DEPTH
    }

    /// Add a line of at most [`MAX_CMD_LEN`] bytes; false if the queue is full.
    pub fn push(&mut self, line: &[u8]) -> bool {
        if self.is_full() || line.len() > MAX_CMD_LEN {
            return false;
        }
        let slot = (self.head + self.count) % LINE_QUEUE_DEPTH;
        self.lines[slot][..line.len()].copy_from_slice(line);
        self.lens[slot] = line.len();
        self.count += 1;
        true
    }

    /// Move the oldest line into `buf`, which must hold [`MAX_CMD_LEN`] bytes.
    pub fn pop(&mut self, buf: &mut [u8]) -> Option<usize> {
        let len = self.lens[self.head];
        if self.is_empty() || buf.len() < len {
            return None;
        }
        buf[..len].copy_from_slice(&self.lines[self.head][..len]);
        self.head = (self.head + 1) % LINE_QUEUE_DEPTH;
        self.count -= 1;
        Some(len)
    }
}

impl Default for LineQueue {
    fn default() -> Self {
        Self::new()
    }
}
