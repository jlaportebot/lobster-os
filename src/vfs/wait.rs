//! The one place where the file system blocks.
//!
//! Kernel threads cannot sleep yet, so [`SleepLock`] spins. Step K2 replaces
//! its body with the sleeping mutex and nothing else has to change: nothing in
//! the file system waits for another thread in any other way (a page being
//! filled or written back is covered by its inode's I/O lock).
//!
//! Rule: a [`SleepLock`] may be held across device I/O, a plain spinlock may
//! not.

use crate::sync::spinlock::{Spinlock, SpinlockGuard};

/// A lock that may be held while waiting for I/O.
pub struct SleepLock<T> {
    inner: Spinlock<T>,
}

/// Access to the data of a held [`SleepLock`].
pub type SleepGuard<'a, T> = SpinlockGuard<'a, T>;

impl<T> SleepLock<T> {
    pub const fn new(value: T) -> Self {
        SleepLock {
            inner: Spinlock::new(value),
        }
    }

    /// Wait for the lock and take it.
    pub fn lock(&self) -> SleepGuard<'_, T> {
        self.inner.lock()
    }
}
