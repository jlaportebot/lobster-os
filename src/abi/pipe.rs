//! Real 64 KiB ring-buffer pipe subsystem (`pipe2`, `F_SETPIPE_SZ`, `EPIPE`).

use alloc::vec;
use alloc::vec::Vec;

use super::errno::Errno;
use super::wait::DEFAULT_PIPE_CAPACITY;

/// Minimum and maximum configurable pipe buffer capacities.
pub const MIN_PIPE_CAPACITY: usize = 4096;
pub const MAX_PIPE_CAPACITY: usize = 1024 * 1024;

/// Single unidirectional byte-stream pipe buffer.
pub struct PipeBuffer {
    buf: Vec<u8>,
    head: usize,
    tail: usize,
    len: usize,
    readers: usize,
    writers: usize,
    nonblock: bool,
}

impl PipeBuffer {
    /// Create a new pipe with default 64 KiB capacity.
    #[must_use]
    pub fn new(nonblock: bool) -> Self {
        Self {
            buf: vec![0_u8; DEFAULT_PIPE_CAPACITY],
            head: 0,
            tail: 0,
            len: 0,
            readers: 1,
            writers: 1,
            nonblock,
        }
    }

    /// Current ring buffer capacity in bytes.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.buf.len()
    }

    /// Number of unread bytes currently buffered.
    #[must_use]
    pub fn available(&self) -> usize {
        self.len
    }

    /// Resize the pipe buffer (`F_SETPIPE_SZ`).
    pub fn set_capacity(&mut self, new_cap: usize) -> Result<usize, Errno> {
        let clamped = new_cap.clamp(MIN_PIPE_CAPACITY, MAX_PIPE_CAPACITY);
        if clamped < self.len {
            return Err(Errno::EBUSY);
        }
        let mut next = vec![0_u8; clamped];
        for i in 0..self.len {
            next[i] = self.buf[(self.head + i) % self.buf.len()];
        }
        self.buf = next;
        self.head = 0;
        self.tail = self.len;
        Ok(clamped)
    }

    /// Close a reader endpoint.
    pub fn close_reader(&mut self) {
        self.readers = self.readers.saturating_sub(1);
    }

    /// Close a writer endpoint.
    pub fn close_writer(&mut self) {
        self.writers = self.writers.saturating_sub(1);
    }

    /// Write bytes into the pipe; returns `EPIPE` if no readers remain.
    pub fn write(&mut self, data: &[u8]) -> Result<usize, Errno> {
        if self.readers == 0 {
            return Err(Errno::EPIPE);
        }
        if data.is_empty() {
            return Ok(0);
        }
        let space = self.buf.len() - self.len;
        if space == 0 {
            return if self.nonblock {
                Err(Errno::EAGAIN)
            } else {
                Err(Errno::ERESTARTSYS)
            };
        }
        let n = data.len().min(space);
        for &byte in &data[..n] {
            self.buf[self.tail] = byte;
            self.tail = (self.tail + 1) % self.buf.len();
        }
        self.len += n;
        Ok(n)
    }

    /// Read bytes from the pipe; returns `Ok(0)` on EOF (no writers left).
    pub fn read(&mut self, out: &mut [u8]) -> Result<usize, Errno> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.len == 0 {
            if self.writers == 0 {
                return Ok(0);
            }
            return if self.nonblock {
                Err(Errno::EAGAIN)
            } else {
                Err(Errno::ERESTARTSYS)
            };
        }
        let n = out.len().min(self.len);
        for slot in &mut out[..n] {
            *slot = self.buf[self.head];
            self.head = (self.head + 1) % self.buf.len();
        }
        self.len -= n;
        Ok(n)
    }
}
