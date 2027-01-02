//! Foreground job tracking, signal disposition helpers, and desktop loop-gap
//! accounting. Replaced the legacy EL0 cooperative-slice preemption module
//! once EL0 processes moved onto dedicated kernel threads.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::spinlock::Spinlock;

use super::Pid;

/// Shell convention: a task ended by signal N reports status 128 + N.
const SIGNAL_STATUS_BASE: i64 = 128;

/// Exit status reported for a task terminated by signal `sig`.
pub fn status_for_signal(sig: u64) -> i64 {
    SIGNAL_STATUS_BASE + sig as i64
}

/// What to do with a signal sent to a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalOutcome {
    /// End the task now.
    Terminate,
    /// Drop the signal (task ignores it).
    Ignore,
    /// Leave it pending for the task's own handler (delivered at its next
    /// syscall entry by `signal::deliver_pending_signals`).
    Queue,
}

/// Decide the fate of `sig` given the task's registered `handler`.
pub fn signal_outcome(sig: u64, handler: u64) -> SignalOutcome {
    if sig == super::signal::SIGKILL {
        return SignalOutcome::Terminate;
    }
    match handler {
        super::signal::SIG_DFL => SignalOutcome::Terminate,
        super::signal::SIG_IGN => SignalOutcome::Ignore,
        _ => SignalOutcome::Queue,
    }
}

static LOOP_LAST_MS: AtomicU64 = AtomicU64::new(0);
static LOOP_MAX_GAP_MS: AtomicU64 = AtomicU64::new(0);

/// Record one desktop frame iteration at uptime `now_ms`.
pub fn note_main_loop_iteration(now_ms: u64) {
    let last = LOOP_LAST_MS.swap(now_ms, Ordering::Relaxed);
    if last != 0 {
        LOOP_MAX_GAP_MS.fetch_max(now_ms.saturating_sub(last), Ordering::Relaxed);
    }
}

/// Longest desktop frame gap since the previous call; resets the window.
pub fn take_max_loop_gap_ms() -> u64 {
    LOOP_MAX_GAP_MS.swap(0, Ordering::Relaxed)
}

/// Start a fresh gap window and forget the current iteration's start.
pub fn restart_loop_gap_window() {
    LOOP_LAST_MS.store(0, Ordering::Relaxed);
    LOOP_MAX_GAP_MS.store(0, Ordering::Relaxed);
}

/// State of the single foreground job started by `run <path>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForegroundState {
    /// No foreground job.
    Idle,
    /// The job is running on its kernel thread.
    Running(Pid),
    /// The job ended; the shell has not yet collected its status.
    Finished(Pid, i64),
}

/// Tracks the foreground job so the shell can wait for or interrupt it.
#[derive(Clone, Copy, Debug)]
pub struct ForegroundJob {
    state: ForegroundState,
}

impl ForegroundJob {
    /// A tracker with no job.
    pub const fn new() -> Self {
        Self {
            state: ForegroundState::Idle,
        }
    }

    /// Register `pid` as the foreground job; false if one is still active
    /// or its status is uncollected.
    pub fn start(&mut self, pid: Pid) -> bool {
        if self.state != ForegroundState::Idle {
            return false;
        }
        self.state = ForegroundState::Running(pid);
        true
    }

    /// Record that `pid` ended. Ignored unless it is the running job.
    pub fn finish(&mut self, pid: Pid, status: i64) -> bool {
        match self.state {
            ForegroundState::Running(p) if p == pid => {
                self.state = ForegroundState::Finished(pid, status);
                true
            }
            _ => false,
        }
    }

    /// PID of the running job, if any.
    pub fn running_pid(&self) -> Option<Pid> {
        match self.state {
            ForegroundState::Running(pid) => Some(pid),
            _ => None,
        }
    }

    /// Hand the finished job's (pid, status) to the shell exactly once.
    pub fn take_finished(&mut self) -> Option<(Pid, i64)> {
        match self.state {
            ForegroundState::Finished(pid, status) => {
                self.state = ForegroundState::Idle;
                Some((pid, status))
            }
            _ => None,
        }
    }
}

impl Default for ForegroundJob {
    fn default() -> Self {
        Self::new()
    }
}

static FOREGROUND: Spinlock<ForegroundJob> = Spinlock::new(ForegroundJob::new());

/// Register `pid` as the foreground job; false if one is already active.
pub fn foreground_start(pid: Pid) -> bool {
    FOREGROUND.lock().start(pid)
}

/// Note that `pid` ended with `status`; no-op unless it is the foreground job.
pub fn foreground_note_exit(pid: Pid, status: i64) -> bool {
    FOREGROUND.lock().finish(pid, status)
}

/// PID of the running foreground job, if any.
pub fn foreground_pid() -> Option<Pid> {
    FOREGROUND.lock().running_pid()
}

/// Collect the finished job's (pid, status), once.
pub fn foreground_take_finished() -> Option<(Pid, i64)> {
    FOREGROUND.lock().take_finished()
}

/// Reset the foreground tracker (used by tests).
#[cfg(test)]
pub fn foreground_reset() {
    *FOREGROUND.lock() = ForegroundJob::new();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_lifecycle() {
        let mut job = ForegroundJob::new();
        assert_eq!(job.running_pid(), None);
        assert!(job.start(7));
        assert!(!job.start(8));
        assert_eq!(job.running_pid(), Some(7));
        assert!(!job.finish(9, 0));
        assert!(job.finish(7, 42));
        assert_eq!(job.take_finished(), Some((7, 42)));
        assert_eq!(job.take_finished(), None);
        assert!(job.start(10));
    }

    #[test]
    fn signal_outcome_matrix() {
        assert_eq!(
            signal_outcome(super::super::signal::SIGKILL, super::super::signal::SIG_IGN),
            SignalOutcome::Terminate
        );
        assert_eq!(
            signal_outcome(super::super::signal::SIGINT, super::super::signal::SIG_DFL),
            SignalOutcome::Terminate
        );
        assert_eq!(
            signal_outcome(super::super::signal::SIGINT, super::super::signal::SIG_IGN),
            SignalOutcome::Ignore
        );
        assert_eq!(
            signal_outcome(super::super::signal::SIGINT, 0x4000),
            SignalOutcome::Queue
        );
        assert_eq!(status_for_signal(2), 130);
    }
}
