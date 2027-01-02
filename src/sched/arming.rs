//! What the scheduler records about its timer so that `schedtest` can judge it
//! whatever the host does: the compare value against the earliest deadline, and
//! when the interrupt that woke a thread was taken.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::clock;
use super::kstack::MAX_THREADS;

static CHECKS: AtomicU64 = AtomicU64::new(0);
static LATE: AtomicU64 = AtomicU64::new(0);
/// Deadline and compare value of the last late one.
static LAST_DEADLINE: AtomicU64 = AtomicU64::new(0);
static LAST_COMPARE: AtomicU64 = AtomicU64::new(0);
/// Ticks added to every programmed deadline; only `schedtest` sets it, to show
/// that the check sees a late one.
static FAULT: AtomicU64 = AtomicU64::new(0);

static SEQUENCE: AtomicU64 = AtomicU64::new(0);
/// By table slot: the order of the last timer wake, its interrupt's time, and
/// how many timer wakes the slot has had.
static WOKEN: [[AtomicU64; 3]; MAX_THREADS] =
    [const { [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)] }; MAX_THREADS];

/// Program the timer for `deadline`.
pub(super) fn program(deadline: Option<u64>) {
    let fault = FAULT.load(Relaxed);
    clock::set(deadline.map(|at| at.saturating_add(fault)));
}

/// The compare value may never be later than the earliest deadline queued.
pub(super) fn verify(earliest: Option<u64>) {
    let Some(deadline) = earliest else {
        return;
    };
    CHECKS.fetch_add(1, Relaxed);
    let compare = clock::armed().unwrap_or(u64::MAX);
    if compare > deadline {
        LATE.fetch_add(1, Relaxed);
        LAST_DEADLINE.store(deadline, Relaxed);
        LAST_COMPARE.store(compare, Relaxed);
    }
}

/// Checks made, how many found the timer late, and the last late pair of
/// deadline and compare value.
pub(super) fn verdict() -> (u64, u64, u64, u64) {
    (
        CHECKS.load(Relaxed),
        LATE.load(Relaxed),
        LAST_DEADLINE.load(Relaxed),
        LAST_COMPARE.load(Relaxed),
    )
}

/// Arm `ticks` late from now on; returns the late count before.
pub(super) fn inject_fault(ticks: u64) -> u64 {
    FAULT.store(ticks, Relaxed);
    LATE.load(Relaxed)
}

/// Stop arming late and take the injected findings out of the count.
pub(super) fn end_fault(late_before: u64) -> u64 {
    FAULT.store(0, Relaxed);
    let seen = LATE.load(Relaxed) - late_before;
    LATE.fetch_sub(seen, Relaxed);
    seen
}

/// The interrupt taken at `taken` wakes the thread in `slot`.
pub(super) fn record_wake(slot: usize, taken: u64) {
    let sequence = SEQUENCE.fetch_add(1, Relaxed) + 1;
    WOKEN[slot][0].store(sequence, Relaxed);
    WOKEN[slot][1].store(taken, Relaxed);
    WOKEN[slot][2].fetch_add(1, Relaxed);
}

/// Order and interrupt time of the last timer wake in `slot`.
pub(super) fn last_wake(slot: usize) -> (u64, u64) {
    (WOKEN[slot][0].load(Relaxed), WOKEN[slot][1].load(Relaxed))
}

/// How many timer wakes `slot` has had.
pub(super) fn wake_count(slot: usize) -> u64 {
    WOKEN[slot][2].load(Relaxed)
}
