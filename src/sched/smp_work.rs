//! Per-core SMP run queues with work stealing and SGI reschedule (K2b).
//!
//! Lock order strictly obeys [`crate::sched`]:
//! `run queues (ascending core id 0 < 1 < 2 < 3)`.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::smp_rq::{
    find_steal_victim, ordered_core_pair, select_wake_cpu, AffinityMask, CoreLoad, MAX_CORES,
};
use crate::sync::Spinlock;

/// Closure executed on any online CPU core.
pub type SmpJob = Box<dyn FnOnce() + Send + 'static>;

/// Per-core runnable job queues protected by independent spinlocks.
static PER_CORE_RQ: [Spinlock<VecDeque<SmpJob>>; MAX_CORES] = [
    Spinlock::new(VecDeque::new()),
    Spinlock::new(VecDeque::new()),
    Spinlock::new(VecDeque::new()),
    Spinlock::new(VecDeque::new()),
];

/// Tracks whether each core is currently idle.
static CORE_IDLE: [AtomicBool; MAX_CORES] = [
    AtomicBool::new(false),
    AtomicBool::new(true),
    AtomicBool::new(true),
    AtomicBool::new(true),
];

/// Cached runnable queue depth per core for lock-free load snapshots.
static CORE_RUNNABLE: [AtomicUsize; MAX_CORES] = [
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
];

/// Set by SGI 0 (`IPI_RESCHEDULE`) on the target core.
static NEED_RESCHED: [AtomicBool; MAX_CORES] = [
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
];

/// Mark `core` as needing a reschedule (called from SGI 0 handler).
#[inline]
pub fn mark_need_resched(core: usize) {
    if core < MAX_CORES {
        NEED_RESCHED[core].store(true, Ordering::Release);
    }
}

/// Take and clear the reschedule flag for `core`.
#[inline]
pub fn take_need_resched(core: usize) -> bool {
    if core < MAX_CORES {
        NEED_RESCHED[core].swap(false, Ordering::AcqRel)
    } else {
        false
    }
}

/// Mark whether `core` is currently idle.
#[inline]
pub fn set_core_idle(core: usize, idle: bool) {
    if core < MAX_CORES {
        CORE_IDLE[core].store(idle, Ordering::Release);
    }
}

/// Build a lock-free snapshot of all cores' load for placement & stealing.
pub fn snapshot_loads() -> [CoreLoad; MAX_CORES] {
    let mut loads = [CoreLoad::offline(); MAX_CORES];
    for (core, load) in loads.iter_mut().enumerate() {
        load.online = crate::smp::is_core_online(core);
        load.is_idle = CORE_IDLE[core].load(Ordering::Acquire);
        load.runnable = CORE_RUNNABLE[core].load(Ordering::Acquire);
    }
    loads
}

/// Enqueue a job using `select_wake_cpu`, returning the target core.
pub fn submit(last_cpu: usize, affinity: AffinityMask, job: SmpJob) -> usize {
    let loads = snapshot_loads();
    let target = select_wake_cpu(&loads, last_cpu, affinity).unwrap_or(0);
    {
        let mut rq = PER_CORE_RQ[target].lock();
        rq.push_back(job);
        CORE_RUNNABLE[target].store(rq.len(), Ordering::Release);
    }
    let me = crate::smp::current_core_id() as usize;
    if target != me {
        mark_need_resched(target);
        crate::smp::ipi::send_reschedule(target as u64);
    }
    target
}

/// Pop one job from `core`'s local queue.
pub fn pop_local(core: usize) -> Option<SmpJob> {
    if core >= MAX_CORES {
        return None;
    }
    let mut rq = PER_CORE_RQ[core].lock();
    let job = rq.pop_front();
    CORE_RUNNABLE[core].store(rq.len(), Ordering::Release);
    job
}

/// Attempt to steal one job from the busiest other online core.
/// Locks the two run queues in strictly ascending core ID order.
pub fn steal_one(thief_core: usize) -> Option<SmpJob> {
    if thief_core >= MAX_CORES {
        return None;
    }
    let loads = snapshot_loads();
    let victim = find_steal_victim(&loads, thief_core)?;
    let (first, second) = ordered_core_pair(thief_core, victim);
    let mut first_guard = PER_CORE_RQ[first].lock();
    let mut second_guard = PER_CORE_RQ[second].lock();
    let victim_guard = if victim == first {
        &mut first_guard
    } else {
        &mut second_guard
    };
    let job = victim_guard.pop_back();
    CORE_RUNNABLE[victim].store(victim_guard.len(), Ordering::Release);
    job
}

/// Run one available job on `core` (local first, then steal).
/// Returns `true` if a job was executed.
pub fn run_one(core: usize) -> bool {
    let job = pop_local(core).or_else(|| steal_one(core));
    match job {
        Some(f) => {
            set_core_idle(core, false);
            f();
            set_core_idle(core, true);
            true
        }
        None => false,
    }
}
