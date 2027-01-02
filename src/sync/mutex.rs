//! A lock whose waiters sleep (ADR 0003 step K2). For thread context only.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use crate::sched::policy::Tid;
use crate::sched::thread;
use crate::sched::wait::WaitQueue;

const UNLOCKED: u32 = u32::MAX;
const BOOT_OWNER: u32 = u32::MAX - 1;

fn current_owner_id() -> u32 {
    thread::current().map_or(BOOT_OWNER, Tid::number)
}

/// Data that one thread at a time may use. Uses FIFO hand-off so a hog
/// relocking in a tight loop cannot starve waiters.
pub struct Mutex<T> {
    owner: AtomicU32,
    waiters: WaitQueue,
    data: UnsafeCell<T>,
}

// SAFETY: the lock gives one thread at a time access to `data`.
unsafe impl<T: Send> Send for Mutex<T> {}
// SAFETY: as above.
unsafe impl<T: Send> Sync for Mutex<T> {}

impl<T> Mutex<T> {
    /// An unlocked mutex.
    pub const fn new(data: T) -> Self {
        Self {
            owner: AtomicU32::new(UNLOCKED),
            waiters: WaitQueue::new(),
            data: UnsafeCell::new(data),
        }
    }

    /// Take the lock, sleeping while another thread has it.
    pub fn lock(&self) -> MutexGuard<'_, T> {
        let me = current_owner_id();
        if self
            .owner
            .compare_exchange(UNLOCKED, me, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            return MutexGuard { mutex: self };
        }
        self.waiters.wait_until(|| {
            let owner = self.owner.load(Ordering::Acquire);
            if owner == me {
                true
            } else if owner == UNLOCKED {
                self.owner
                    .compare_exchange(UNLOCKED, me, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
            } else {
                false
            }
        });
        MutexGuard { mutex: self }
    }
}

impl<T: Default> Default for Mutex<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

/// The lock, held until dropped.
pub struct MutexGuard<'a, T> {
    mutex: &'a Mutex<T>,
}

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the guard holds the lock.
        unsafe { &*self.mutex.data.get() }
    }
}

impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: the guard holds the lock.
        unsafe { &mut *self.mutex.data.get() }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.mutex.waiters.unlock_handoff(|next| {
            let next_owner = next.map_or(UNLOCKED, Tid::number);
            self.mutex.owner.store(next_owner, Ordering::Release);
        });
    }
}
