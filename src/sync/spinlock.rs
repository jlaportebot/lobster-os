//! AArch64 spinlock implementation using atomic operations

#[cfg(not(feature = "std"))]
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "std")]
use std::sync::Mutex as StdMutex;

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
    }

    /// Release the spinlock
    pub fn unlock(&self) {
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

impl<'a> SpinlockRawGuard<'a> {
    fn new(spinlock: &'a SpinlockRaw) -> Self {
        spinlock.lock();
        Self { spinlock }
    }
}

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
        let irq_state = disable_irqs_save();

        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }

        IrqSafeSpinlockGuard {
            spinlock: self,
            irq_enabled: irq_state,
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
    irq_enabled: bool,
}

impl<'a> Drop for IrqSafeSpinlockGuard<'a> {
    fn drop(&mut self) {
        self.spinlock.locked.store(false, Ordering::Release);

        if self.irq_enabled {
            crate::arch::cpu::enable_irqs();
        }
    }
}

/// Helper function to save IRQ state and disable IRQs
fn disable_irqs_save() -> bool {
    crate::arch::cpu::disable_irqs();
    false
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
