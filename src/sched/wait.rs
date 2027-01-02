//! Blocking (ADR 0003 step K2). A sleeper is on the queue and marked sleeping
//! before it tests its condition, so a wake between the test and the switch is
//! never lost. Waking is safe from an interrupt handler.

use core::cell::UnsafeCell;
use core::time::Duration;

use super::clock;
use super::dispatch::{Alarm, Waiters};
use super::thread::{self, State};

/// Why a wait ended without its condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitError {
    /// The thread was told to end.
    Interrupted,
    /// The time ran out.
    TimedOut,
}

/// Threads waiting for the same kind of event.
pub struct WaitQueue {
    waiters: UnsafeCell<Waiters>,
}

// SAFETY: `waiters` is only reached under the scheduler lock (`with`).
unsafe impl Sync for WaitQueue {}

impl WaitQueue {
    /// A queue with no sleepers.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            waiters: UnsafeCell::new(Waiters::new()),
        }
    }

    fn with<R>(&self, work: impl FnOnce(&mut State, &mut Waiters) -> R) -> Option<R> {
        // SAFETY: `thread::with` holds the scheduler lock, and `work` does not
        // re-enter, so this is the only reference.
        thread::with(|state| work(state, unsafe { &mut *self.waiters.get() }))
    }

    /// Wake the thread that has waited longest and run `work` atomically
    /// under the scheduler lock with the woken thread's [`Tid`], if any.
    pub fn unlock_handoff(&self, work: impl FnOnce(Option<super::policy::Tid>)) {
        let _ = self.with(|s, waiters| {
            let next = s.dispatch.wake_one_tid(waiters);
            work(next);
        });
    }

    /// Wake the thread that has waited longest.
    pub fn wake_one(&self) {
        self.with(|s, waiters| s.dispatch.wake_one(waiters));
    }

    /// Wake every waiting thread.
    pub fn wake_all(&self) {
        self.with(|s, waiters| s.dispatch.wake_all(waiters));
    }

    /// Sleep until `condition` holds.
    pub fn wait_until(&self, mut condition: impl FnMut() -> bool) {
        // Neither interruptible nor timed, so it only returns with success.
        let _ = self.wait(&mut condition, None, false);
    }

    /// Sleep until `condition` holds or the thread is killed.
    pub fn wait_interruptible(&self, mut condition: impl FnMut() -> bool) -> Result<(), WaitError> {
        self.wait(&mut condition, None, true)
    }

    /// Sleep until `condition` holds, for at most `timeout`; with
    /// `interruptible`, a kill ends the sleep too.
    pub fn wait_until_timeout(
        &self,
        mut condition: impl FnMut() -> bool,
        timeout: Duration,
        interruptible: bool,
    ) -> Result<(), WaitError> {
        let micros = u64::try_from(timeout.as_micros()).unwrap_or(u64::MAX);
        let deadline = clock::ticks().saturating_add(clock::ticks_in_us(micros));
        self.wait(&mut condition, Some(deadline), interruptible)
    }

    fn wait(
        &self,
        condition: &mut dyn FnMut() -> bool,
        deadline: Option<u64>,
        interruptible: bool,
    ) -> Result<(), WaitError> {
        crate::sync::spinlock::assert_may_sleep();
        loop {
            self.prepare(deadline, interruptible);
            // Only now: whoever makes it true from here on finds us queued.
            let outcome = if condition() {
                Some(Ok(()))
            } else if interruptible && self.killed() {
                Some(Err(WaitError::Interrupted))
            } else if deadline.is_some_and(|at| clock::ticks() >= at) {
                Some(Err(WaitError::TimedOut))
            } else {
                thread::switch_away();
                None
            };
            self.with(|s, waiters| s.dispatch.finish_wait(waiters));
            if let Some(result) = outcome {
                return result;
            }
        }
    }

    fn prepare(&self, deadline: Option<u64>, interruptible: bool) {
        self.with(|s, waiters| {
            s.dispatch.prepare_wait(waiters, interruptible);
            // A deadline already past is seen by the test that follows. Arming
            // it would interrupt a sleeper the timer has already woken, again.
            if let Some(at) = deadline.filter(|&at| clock::ticks() < at) {
                let me = s.dispatch.current();
                s.dispatch.arm(at, Alarm::Wake(me));
                thread::program(s);
            }
        });
    }

    fn killed(&self) -> bool {
        thread::with(|s| s.dispatch.current_killed()) == Some(true)
    }
}

impl Default for WaitQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Block the calling thread for `duration`; a kill ends it early.
pub fn sleep(duration: Duration) -> Result<(), WaitError> {
    let micros = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
    sleep_until(clock::ticks().saturating_add(clock::ticks_in_us(micros)))
}

/// Block the calling thread until the counter reaches `deadline`; a kill ends
/// it early.
pub fn sleep_until(deadline: u64) -> Result<(), WaitError> {
    match WaitQueue::new().wait(&mut || false, Some(deadline), true) {
        Err(WaitError::Interrupted) => Err(WaitError::Interrupted),
        _ => Ok(()),
    }
}
