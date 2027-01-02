//! Real `eventfd2` counter object (`EFD_SEMAPHORE`, `EFD_NONBLOCK`).

use super::errno::Errno;

/// Maximum value an eventfd counter can hold before overflowing.
pub const EVENTFD_MAX: u64 = u64::MAX - 1;

/// Kernel `eventfd2` state.
#[derive(Clone, Copy, Debug)]
pub struct EventFd {
    counter: u64,
    semaphore: bool,
    nonblock: bool,
}

impl EventFd {
    /// Create a new `eventfd2` with initial counter value and mode flags.
    #[must_use]
    pub const fn new(initval: u32, semaphore: bool, nonblock: bool) -> Self {
        Self {
            counter: initval as u64,
            semaphore,
            nonblock,
        }
    }

    /// Current counter value.
    #[must_use]
    pub const fn value(&self) -> u64 {
        self.counter
    }

    /// Add `val` to the counter (`u64::MAX` is invalid).
    pub fn write(&mut self, val: u64) -> Result<(), Errno> {
        if val == u64::MAX {
            return Err(Errno::EINVAL);
        }
        let room = EVENTFD_MAX.saturating_sub(self.counter);
        if val > room {
            return if self.nonblock {
                Err(Errno::EAGAIN)
            } else {
                Err(Errno::ERESTARTSYS)
            };
        }
        self.counter += val;
        Ok(())
    }

    /// Consume from the counter (1 in semaphore mode, all otherwise).
    pub fn read(&mut self) -> Result<u64, Errno> {
        if self.counter == 0 {
            return if self.nonblock {
                Err(Errno::EAGAIN)
            } else {
                Err(Errno::ERESTARTSYS)
            };
        }
        if self.semaphore {
            self.counter -= 1;
            Ok(1)
        } else {
            let val = self.counter;
            self.counter = 0;
            Ok(val)
        }
    }
}
