//! AArch64 spinlock implementation using atomic operations

#[cfg(not(feature = "std"))]
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "std")]
use std::sync::Mutex as StdMutex;

/// Spinlocks each core holds, counted in debug builds only.
#[cfg(all(debug_assertions, not(feature = "std")))]
static HELD: [core::sync::atomic::AtomicU32; crate::smp::CORE_COUNT] =
    [const { core::sync::atomic::AtomicU32::new(0) }; crate::smp::CORE_COUNT];

#[cfg(all(debug_assertions, not(feature = "std")))]
fn held_slot() -> &'static core::sync::atomic::AtomicU32 {
    &HELD[crate::smp::current_core_id() as usize % crate::smp::CORE_COUNT]
}

fn note_locked() {
    #[cfg(all(debug_assertions, not(feature = "std")))]
    held_slot().fetch_add(1, Ordering::Relaxed);
}

fn note_unlocked() {
    #[cfg(all(debug_assertions, not(feature = "std")))]
    held_slot().fetch_sub(1, Ordering::Relaxed);
}

/// Panics in debug builds when the caller holds a spinlock: it may not sleep.
pub fn assert_may_sleep() {
    #[cfg(all(debug_assertions, not(feature = "std")))]
    assert_eq!(
        held_slot().load(Ordering::Relaxed),
        0,
        "sleeping while holding a spinlock"
    );
}

/// Raw spinlock implementation (no data protection)
pub struct SpinlockRaw {
    locked: AtomicBool,
}

impl SpinlockRaw {
    /// Create a new unlocked spinlock
    pub const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
        }
    }

    /// Acquire the spinlock, blocking until available
    pub fn lock(&self) {
        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        note_locked();
    }

    /// Release the spinlock
    pub fn unlock(&self) {
        note_unlocked();
        self.locked.store(false, Ordering::Release);
    }
}

impl Default for SpinlockRaw {
    fn default() -> Self {
        Self::new()
    }
}

/// A RAII guard that unlocks the spinlock when dropped
pub struct SpinlockRawGuard<'a> {
    spinlock: &'a SpinlockRaw,
}

impl<'a> SpinlockRawGuard<'a> {}

impl<'a> Drop for SpinlockRawGuard<'a> {
    fn drop(&mut self) {
        self.spinlock.unlock();
    }
}

/// An IRQ-safe variant that disables interrupts while holding the lock
pub struct IrqSafeSpinlock {
    locked: AtomicBool,
}

impl IrqSafeSpinlock {
    pub const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
        }
    }

    pub fn lock(&self) -> IrqSafeSpinlockGuard<'_> {
        let daif = crate::arch::cpu::irq_save();

        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        note_locked();

        IrqSafeSpinlockGuard {
            spinlock: self,
            daif,
        }
    }
}

impl Default for IrqSafeSpinlock {
    fn default() -> Self {
        Self::new()
    }
}

pub struct IrqSafeSpinlockGuard<'a> {
    spinlock: &'a IrqSafeSpinlock,
    /// Exception mask to restore on unlock.
    daif: u64,
}

impl<'a> Drop for IrqSafeSpinlockGuard<'a> {
    fn drop(&mut self) {
        note_unlocked();
        self.spinlock.locked.store(false, Ordering::Release);

        crate::arch::cpu::irq_restore(self.daif);
    }
}

/// A generic spinlock wrapper that protects arbitrary data
/// This is const-compatible for static initialization and replaces `static mut`
#[cfg(not(feature = "std"))]
pub struct Spinlock<T> {
    lock: SpinlockRaw,
    data: UnsafeCell<T>,
}

// Safe to send since we only access data through the lock
#[cfg(not(feature = "std"))]
unsafe impl<T: Send> Send for Spinlock<T> {}
#[cfg(not(feature = "std"))]
unsafe impl<T: Send> Sync for Spinlock<T> {}

#[cfg(not(feature = "std"))]
impl<T> Spinlock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            lock: SpinlockRaw::new(),
            data: UnsafeCell::new(value),
        }
    }

    /// Acquire the lock and get mutable access to the data
    pub fn lock(&self) -> SpinlockGuard<'_, T> {
        self.lock.lock();
        SpinlockGuard { data: self }
    }
}

/// RAII guard for Spinlock that provides mutable access to the inner data
#[cfg(not(feature = "std"))]
pub struct SpinlockGuard<'a, T> {
    data: &'a Spinlock<T>,
}

#[cfg(not(feature = "std"))]
impl<'a, T> Drop for SpinlockGuard<'a, T> {
    fn drop(&mut self) {
        self.data.lock.unlock();
    }
}

#[cfg(not(feature = "std"))]
impl<'a, T> Deref for SpinlockGuard<'a, T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        unsafe { &*self.data.data.get() }
    }
}

#[cfg(not(feature = "std"))]
impl<'a, T> DerefMut for SpinlockGuard<'a, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe { &mut *self.data.data.get() }
    }
}

/// Std-enabled spinlock using std::sync::Mutex for host testing
#[cfg(feature = "std")]
pub struct Spinlock<T> {
    lock: StdMutex<T>,
}

#[cfg(feature = "std")]
impl<T> Spinlock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            lock: StdMutex::new(value),
        }
    }

    pub fn lock(&self) -> SpinlockGuard<'_, T> {
        SpinlockGuard {
            guard: self.lock.lock().unwrap(),
        }
    }
}

/// RAII guard for std Spinlock
#[cfg(feature = "std")]
pub struct SpinlockGuard<'a, T> {
    guard: std::sync::MutexGuard<'a, T>,
}

#[cfg(feature = "std")]
impl<'a, T> Deref for SpinlockGuard<'a, T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

#[cfg(feature = "std")]
impl<'a, T> DerefMut for SpinlockGuard<'a, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}
