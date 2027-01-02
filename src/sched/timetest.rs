//! The timer parts of `schedtest`. What the kernel controls is judged strictly
//! under any load; how late a sleep ends also depends on the host, so its limit
//! is the caller's to set.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering::SeqCst};
use core::time::Duration;

use super::schedtest::{check, join_all, start, Outcome};
use super::wait::{self, WaitQueue};
use super::{arming, clock, thread};
use crate::arch::cpu;
use crate::sync::mutex::Mutex;

const SLEEPERS: u32 = 20;
const SLEEPS_EACH: u64 = 50;
const ORDERED: u64 = 16;
/// Longest all sleepers together may take before one counts as lost.
const ALL_DONE: Duration = Duration::from_secs(60);

/// Upper limits in microseconds; 0 means report only.
#[derive(Clone, Copy)]
pub struct Limits {
    /// How late any sleep may end.
    pub late_us: u64,
    /// p99 from the timer interrupt to the woken thread running.
    pub wake_p99_us: u64,
}

fn micros(ticks: u64) -> u64 {
    ticks.saturating_mul(1_000_000) / clock::frequency()
}

/// One sleep as it was seen.
struct Slept {
    /// Microseconds past the deadline.
    late_us: u64,
    early: bool,
    /// Order of the timer wake and microseconds from its interrupt to here;
    /// None when the deadline passed before the thread was off the CPU.
    wake: Option<(u64, u64)>,
    /// Timer wakes this one sleep took.
    timer_wakes: u64,
}

fn sleep_to(deadline: u64) -> Slept {
    let slot = thread::current().map_or(0, |tid| tid.slot());
    let before = arming::last_wake(slot).0;
    let count = arming::wake_count(slot);
    // Nothing kills these threads.
    let _ = wait::sleep_until(deadline);
    let now = clock::ticks();
    let (sequence, taken) = arming::last_wake(slot);
    Slept {
        late_us: micros(now.saturating_sub(deadline)),
        early: now < deadline,
        wake: (sequence != before).then(|| (sequence, micros(now - taken))),
        timer_wakes: arming::wake_count(slot) - count,
    }
}

fn sleep_for(us: u64) -> Slept {
    sleep_to(clock::ticks() + clock::ticks_in_us(us))
}

#[derive(Default)]
struct Samples {
    all: Mutex<Vec<Slept>>,
    done: AtomicU32,
    finished: WaitQueue,
}

/// Run `body` in a sleeper thread that reports to `samples`.
fn sleeper(
    samples: &Arc<Samples>,
    body: impl FnOnce(&Samples) + Send + 'static,
) -> Result<super::policy::Tid, String> {
    let samples = Arc::clone(samples);
    start("sleeper", move || {
        body(&samples);
        samples.done.fetch_add(1, SeqCst);
        samples.finished.wake_all();
    })
}

/// `p50 x p99 y max z`, and the p99 and max themselves.
fn spread(mut values: Vec<u64>) -> (String, u64, u64) {
    values.sort_unstable();
    let at = |percent: usize| {
        let index = (values.len() * percent / 100).min(values.len().saturating_sub(1));
        values.get(index).copied().unwrap_or(0)
    };
    let (p50, p99, max) = (at(50), at(99), at(100));
    (format!("p50 {p50} p99 {p99} max {max} us"), p99, max)
}

fn limit_text(limit: u64) -> String {
    match limit {
        0 => String::from("not asserted"),
        us => format!("limit {us} us"),
    }
}

fn within(value: u64, limit: u64) -> bool {
    limit == 0 || value < limit
}

/// Many sleepers with different periods, so that shorter deadlines keep being
/// set while longer ones are armed, and one long one. None ends early or is
/// lost.
pub fn sleeps(limits: Limits) -> Outcome {
    let samples = Arc::new(Samples::default());
    let mut threads = alloc::vec![sleeper(&samples, |s| {
        let slept = sleep_for(200_000);
        s.all.lock().push(slept);
    })?];
    for i in 0..u64::from(SLEEPERS) {
        threads.push(sleeper(&samples, move |s| {
            for round in 0..SLEEPS_EACH {
                let slept = sleep_for(1000 + (i * 7 + round * 13) % 40 * 100);
                s.all.lock().push(slept);
            }
        })?);
    }
    let all_done = || samples.done.load(SeqCst) == SLEEPERS + 1;
    let waited = samples
        .finished
        .wait_until_timeout(all_done, ALL_DONE, false);
    check(waited.is_ok(), "a sleeper was lost")?;
    join_all(threads);
    let all = samples.all.lock();
    judge_sleeps(&all, limits)
}

fn judge_sleeps(all: &[Slept], limits: Limits) -> Outcome {
    let (late, _, worst) = spread(all.iter().map(|s| s.late_us).collect());
    let wakes: Vec<u64> = all.iter().filter_map(|s| s.wake.map(|w| w.1)).collect();
    let woken = wakes.len();
    let (wake, p99, _) = spread(wakes);
    let found = format!(
        "{} sleeps, late {late} ({}); interrupt to running {wake} over {woken} ({})",
        all.len(),
        limit_text(limits.late_us),
        limit_text(limits.wake_p99_us),
    );
    let early = all.iter().filter(|s| s.early).count();
    check(early == 0, "a sleep ended early")?;
    let twice = all.iter().filter(|s| s.timer_wakes > 1).count();
    check(
        twice == 0,
        &format!("{twice} sleeps were woken by the timer more than once"),
    )?;
    check(woken * 2 > all.len(), "too few sleeps ended by the timer")?;
    check(within(worst, limits.late_us), &found)?;
    check(within(p99, limits.wake_p99_us), &found)?;
    Ok(found)
}

/// Sleepers armed in a mixed order wake in the order of their deadlines.
pub fn wake_order() -> Outcome {
    let samples = Arc::new(Samples::default());
    let order = Arc::new(Mutex::new(Vec::new()));
    let base = clock::ticks() + clock::ticks_in_us(50_000);
    let mut threads = Vec::new();
    for i in 0..ORDERED {
        // 5 and 16 share no factor: every rank once.
        let rank = i * 5 % ORDERED;
        let order = Arc::clone(&order);
        threads.push(sleeper(&samples, move |_| {
            let slept = sleep_to(base + clock::ticks_in_us(rank * 300));
            order.lock().push((rank, slept));
        })?);
    }
    join_all(threads);
    let mut order = order.lock();
    order.sort_unstable_by_key(|entry| entry.0);
    check(!order.iter().any(|e| e.1.early), "a sleep ended early")?;
    let sequence: Vec<u64> = order.iter().filter_map(|e| e.1.wake.map(|w| w.0)).collect();
    check(sequence.len() * 4 >= order.len() * 3, "too few timer wakes")?;
    check(
        sequence.windows(2).all(|w| w[0] < w[1]),
        "woken out of order",
    )?;
    Ok(format!("{} timer wakes in deadline order", sequence.len()))
}

/// A comparator set behind the counter is pending at once.
pub fn past_deadline() -> Outcome {
    let daif = cpu::irq_save();
    clock::set(Some(
        clock::ticks().saturating_sub(clock::ticks_in_us(1000)),
    ));
    let fired = clock::fired();
    cpu::irq_restore(daif);
    // The interrupt has been taken and the handler has set the timer again.
    check(fired, "a deadline in the past did not fire")?;
    Ok(String::from("fired at once"))
}

/// With the periodic tick stopped only the one-shot timer can end a sleep, so
/// a short one set after a long one proves the timer was set again.
pub fn earlier_deadline() -> Outcome {
    /// Far below the long sleeper's deadline, far above a slow wake.
    const BOUND_US: u64 = 400_000;
    thread::stop_tick();
    let long = start("long-sleep", || {
        sleep_for(500_000);
    });
    thread::yield_now();
    let late = sleep_for(5000).late_us;
    let joined = long.map(thread::join);
    thread::start_tick(10_000);
    joined?;
    let found = format!("5 ms sleep behind a 500 ms one late by {late} us");
    check(late < BOUND_US, &found)?;
    Ok(found)
}

/// The compare check must see a timer armed 5 ms late.
pub fn late_arm_is_seen() -> Outcome {
    let before = arming::inject_fault(clock::ticks_in_us(5000));
    sleep_for(1000);
    let seen = arming::end_fault(before);
    thread::reprogram();
    check(seen > 0, "a late compare value went unnoticed")?;
    Ok(format!("armed 5 ms late on purpose, seen {seen} times"))
}

/// At no point of this boot was the compare value later than the earliest
/// deadline.
pub fn compare_value() -> Outcome {
    let (checks, late, deadline, compare) = arming::verdict();
    let found = format!("{checks} checks, {late} late");
    check(
        late == 0,
        &format!("{found}; last: deadline {deadline}, compare {compare}"),
    )?;
    Ok(found)
}

/// What the scheduler's own hardware accesses cost, in nanoseconds per call.
/// A hypervisor may trap them. Reported, not judged.
pub fn costs() -> Outcome {
    const CALLS: u64 = 2000;
    let per_call = |call: &dyn Fn()| {
        let started = clock::nanos();
        (0..CALLS).for_each(|_| call());
        (clock::nanos() - started) / CALLS
    };
    let counter = per_call(&|| {
        core::hint::black_box(clock::ticks());
    });
    let compare = per_call(&|| {
        core::hint::black_box(clock::armed());
    });
    let locked = per_call(&|| {
        core::hint::black_box(thread::current());
    });
    Ok(format!(
        "counter read {counter} ns, compare read {compare} ns, scheduler lock {locked} ns"
    ))
}
