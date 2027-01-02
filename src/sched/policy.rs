//! Which thread runs next (ADR 0003 step K2): three classes, fair threads by
//! lowest virtual runtime, and a cap on realtime time. Pure data structure.
//!
//! Only [`RunQueue::reserve`] allocates. The other calls stay within the
//! reserved capacity, so an interrupt handler may wake a thread.

use alloc::collections::{BinaryHeap, VecDeque};
use core::cmp::Reverse;

/// A thread's name in every scheduler structure: its table slot, and how often
/// that slot has been used, so that a stale name never matches a new thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tid(u32);

/// Bits of a [`Tid`] that hold the table slot.
const SLOT_BITS: u32 = 16;

impl Tid {
    /// The name of generation `generation` of table slot `slot`.
    #[must_use]
    pub const fn new(slot: u16, generation: u16) -> Self {
        Self(((generation as u32) << SLOT_BITS) | slot as u32)
    }

    /// The name as one number, for reports.
    #[must_use]
    pub const fn number(self) -> u32 {
        self.0
    }

    /// Index into the thread table.
    #[must_use]
    pub const fn slot(self) -> usize {
        (self.0 & 0xFFFF) as usize
    }
}

/// Scheduling class, highest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Input and audio: runs before everything else, within [`RT_BUDGET_NS`].
    Realtime,
    /// Everything else, shared by nice weight.
    Fair,
    /// Runs only when nothing else can.
    Idle,
}

/// The window the realtime cap is measured over.
pub const RT_PERIOD_NS: u64 = 1_000_000_000;
/// Realtime threads get at most this much of each window (80 %).
pub const RT_BUDGET_NS: u64 = 800_000_000;
/// A woken fair thread takes the CPU only if it is this far behind.
pub const WAKE_GRANULARITY_NS: u64 = 1_000_000;
/// The most virtual runtime a sleeper is credited with when it wakes.
pub const SLEEPER_CREDIT_NS: u64 = 3_000_000;

/// Weight of nice 0.
const NICE_0_WEIGHT: u64 = 1024;
/// Lowest nice value (highest share).
pub const NICE_MIN: i8 = -20;
/// Highest nice value (lowest share).
pub const NICE_MAX: i8 = 19;
/// Linux's nice-to-weight table: each step is about 10 % of CPU.
const WEIGHTS: [u64; 40] = [
    88761, 71755, 56483, 46273, 36291, 29154, 23254, 18705, 14949, 11916, 9548, 7620, 6100, 4904,
    3906, 3121, 2501, 1991, 1586, 1277, 1024, 820, 655, 526, 423, 335, 272, 215, 172, 137, 110, 87,
    70, 56, 45, 36, 29, 23, 18, 15,
];

/// The share a nice value stands for.
#[must_use]
pub fn weight_of(nice: i8) -> u64 {
    let nice = nice.clamp(NICE_MIN, NICE_MAX);
    WEIGHTS[(i16::from(nice) - i16::from(NICE_MIN)) as usize]
}

/// What the policy knows about one thread.
#[derive(Clone, Copy, Debug)]
pub struct Entity {
    /// The thread.
    pub tid: Tid,
    /// Its class.
    pub class: Class,
    /// Its nice value; only fair threads are weighted.
    pub nice: i8,
    /// Weighted time it has run.
    pub vruntime: u64,
}

impl Entity {
    /// A thread that has not run.
    #[must_use]
    pub const fn new(tid: Tid, class: Class, nice: i8) -> Self {
        Self {
            tid,
            class,
            nice,
            vruntime: 0,
        }
    }
}

/// The threads of one core that are ready to run.
pub struct RunQueue {
    realtime: VecDeque<Tid>,
    fair: BinaryHeap<Reverse<(u64, u64, Tid)>>,
    idle: VecDeque<Tid>,
    min_vruntime: u64,
    arrivals: u64,
    rt_window_start: u64,
    rt_used: u64,
}

impl RunQueue {
    /// An empty queue.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            realtime: VecDeque::new(),
            fair: BinaryHeap::new(),
            idle: VecDeque::new(),
            min_vruntime: 0,
            arrivals: 0,
            rt_window_start: 0,
            rt_used: 0,
        }
    }

    /// Make room for `threads` ready threads of any class.
    pub fn reserve(&mut self, threads: usize) {
        self.realtime
            .reserve(threads.saturating_sub(self.realtime.len()));
        self.fair.reserve(threads.saturating_sub(self.fair.len()));
        self.idle.reserve(threads.saturating_sub(self.idle.len()));
    }

    /// Bound the credit of a thread that is new or has slept: it goes ahead of
    /// the others, but cannot keep the CPU for as long as it was away.
    pub fn place_woken(&self, entity: &mut Entity) {
        let floor = self.min_vruntime.saturating_sub(SLEEPER_CREDIT_NS);
        entity.vruntime = entity.vruntime.max(floor);
    }

    /// Add a ready thread.
    pub fn enqueue(&mut self, entity: &Entity) {
        match entity.class {
            Class::Realtime => self.realtime.push_back(entity.tid),
            Class::Fair => {
                self.arrivals += 1;
                let key = (entity.vruntime, self.arrivals, entity.tid);
                self.fair.push(Reverse(key));
            }
            Class::Idle => self.idle.push_back(entity.tid),
        }
    }

    /// Take the thread that runs next.
    pub fn pick(&mut self, now: u64) -> Option<Tid> {
        if self.realtime_may_run(now) {
            return self.realtime.pop_front();
        }
        if let Some(Reverse((vruntime, _, tid))) = self.fair.pop() {
            self.min_vruntime = self.min_vruntime.max(vruntime);
            return Some(tid);
        }
        self.idle.pop_front()
    }

    /// True when a thread above the idle class can run now.
    #[must_use]
    pub fn has_work(&mut self, now: u64) -> bool {
        self.realtime_may_run(now) || !self.fair.is_empty()
    }

    fn realtime_may_run(&mut self, now: u64) -> bool {
        self.roll_window(now);
        !self.realtime.is_empty() && self.rt_used < RT_BUDGET_NS
    }

    /// When a realtime thread is throttled, the time its budget window resets.
    #[must_use]
    pub fn rt_window_end(&self) -> Option<u64> {
        if !self.realtime.is_empty() && self.rt_used >= RT_BUDGET_NS {
            Some(self.rt_window_start.saturating_add(RT_PERIOD_NS))
        } else {
            None
        }
    }

    fn roll_window(&mut self, now: u64) {
        if now.saturating_sub(self.rt_window_start) >= RT_PERIOD_NS {
            let elapsed = now.saturating_sub(self.rt_window_start);
            let periods = elapsed / RT_PERIOD_NS;
            self.rt_window_start = self
                .rt_window_start
                .saturating_add(periods.saturating_mul(RT_PERIOD_NS));
            self.rt_used = 0;
        }
    }

    /// Account `ran` nanoseconds, ending at `now`, to the thread that ran.
    pub fn charge(&mut self, entity: &mut Entity, ran: u64, now: u64) {
        match entity.class {
            Class::Realtime => {
                let window_end = self.rt_window_start.saturating_add(RT_PERIOD_NS);
                if now >= window_end {
                    let in_new = now.saturating_sub(window_end).min(ran);
                    self.roll_window(now);
                    self.rt_used = in_new;
                } else {
                    self.rt_used = self.rt_used.saturating_add(ran);
                }
            }
            Class::Fair => {
                let weighted = ran.saturating_mul(NICE_0_WEIGHT) / weight_of(entity.nice);
                entity.vruntime = entity.vruntime.saturating_add(weighted);
            }
            Class::Idle => {}
        }
    }

    /// True when `current`, which has run `ran` nanoseconds since it was last
    /// charged, should give the CPU to a ready thread.
    #[must_use]
    pub fn tick_preempts(&mut self, current: &Entity, ran: u64, now: u64) -> bool {
        if current.class == Class::Realtime {
            return self.rt_used.saturating_add(ran) >= RT_BUDGET_NS && !self.fair.is_empty();
        }
        if self.realtime_may_run(now) {
            return true;
        }
        let Some(&Reverse((next, _, _))) = self.fair.peek() else {
            return false;
        };
        let weighted = ran.saturating_mul(NICE_0_WEIGHT) / weight_of(current.nice);
        current.class == Class::Idle
            || current.vruntime.saturating_add(weighted) > next + WAKE_GRANULARITY_NS
    }
}

impl Default for RunQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// True when the thread that just woke should take the CPU from `current`.
#[must_use]
pub fn wake_preempts(woken: &Entity, current: &Entity) -> bool {
    match (woken.class, current.class) {
        (Class::Realtime, Class::Realtime) => false,
        (Class::Realtime, _) => true,
        (Class::Fair, Class::Fair) => current.vruntime > woken.vruntime + WAKE_GRANULARITY_NS,
        (Class::Fair, Class::Idle) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLICE_NS: u64 = 1_000_000;

    fn entity(slot: u16, class: Class, nice: i8) -> Entity {
        Entity::new(Tid::new(slot, 0), class, nice)
    }

    /// Run `threads`, always runnable, for `slices`; the time each one got.
    fn run(threads: &mut [Entity], slices: u64) -> Vec<u64> {
        let mut queue = RunQueue::new();
        queue.reserve(threads.len());
        threads.iter().for_each(|t| queue.enqueue(t));
        let mut got = vec![0; threads.len()];
        for step in 0..slices {
            let now = step * SLICE_NS;
            let Some(tid) = queue.pick(now) else {
                continue;
            };
            let thread = &mut threads[tid.slot()];
            queue.charge(thread, SLICE_NS, now + SLICE_NS);
            got[tid.slot()] += SLICE_NS;
            queue.enqueue(thread);
        }
        got
    }

    #[test]
    fn fair_threads_share_time_by_nice_weight_within_two_percent() {
        for nices in [[0, 0, 0], [-10, 0, 0], [-5, 0, 5], [-10, 0, 10]] {
            let mut threads: Vec<Entity> = (0..3u16)
                .map(|i| entity(i, Class::Fair, nices[usize::from(i)]))
                .collect();
            let got = run(&mut threads, 200_000);
            let total: u64 = got.iter().sum();
            let weights: u64 = nices.iter().map(|&n| weight_of(n)).sum();
            for (i, &nice) in nices.iter().enumerate() {
                let want = weight_of(nice) as f64 / weights as f64;
                let have = got[i] as f64 / total as f64;
                assert!(
                    (have / want - 1.0).abs() < 0.02,
                    "{nices:?} {i}: {have} {want}"
                );
            }
        }
    }

    #[test]
    fn the_lowest_weight_is_not_starved_by_the_highest() {
        let mut threads = [
            entity(0, Class::Fair, NICE_MIN),
            entity(1, Class::Fair, NICE_MAX),
        ];
        let got = run(&mut threads, 20_000);
        assert!(got[1] >= 2 * SLICE_NS, "{got:?}");
    }

    #[test]
    fn a_realtime_thread_gets_no_more_than_80_percent() {
        let mut threads = [entity(0, Class::Realtime, 0), entity(1, Class::Fair, 0)];
        let got = run(&mut threads, 10 * RT_PERIOD_NS / SLICE_NS);
        assert_eq!(got[0], 10 * RT_BUDGET_NS);
        assert_eq!(got[1], 10 * (RT_PERIOD_NS - RT_BUDGET_NS));
    }

    #[test]
    fn a_throttled_realtime_thread_leaves_the_rest_of_the_window_idle() {
        let mut threads = [entity(0, Class::Realtime, 0), entity(1, Class::Idle, 0)];
        let got = run(&mut threads, RT_PERIOD_NS / SLICE_NS);
        assert_eq!(got, [RT_BUDGET_NS, RT_PERIOD_NS - RT_BUDGET_NS]);
    }

    #[test]
    fn the_idle_class_runs_only_when_nothing_else_can() {
        let mut threads = [entity(0, Class::Idle, 0), entity(1, Class::Fair, NICE_MAX)];
        let got = run(&mut threads, 100);
        assert_eq!(got, [0, 100 * SLICE_NS]);
    }

    #[test]
    fn a_long_sleeper_is_credited_a_bounded_amount() {
        let mut queue = RunQueue::new();
        let mut runner = entity(0, Class::Fair, 0);
        runner.vruntime = 1_000_000_000;
        queue.enqueue(&runner);
        assert_eq!(queue.pick(0), Some(runner.tid));
        let mut sleeper = entity(1, Class::Fair, 0);
        queue.place_woken(&mut sleeper);
        assert_eq!(sleeper.vruntime, runner.vruntime - SLEEPER_CREDIT_NS);
        assert!(wake_preempts(&sleeper, &runner));
        assert!(!wake_preempts(&runner, &sleeper));
    }

    #[test]
    fn a_wake_preempts_by_class() {
        let realtime = entity(0, Class::Realtime, 0);
        let fair = entity(1, Class::Fair, 0);
        let idle = entity(2, Class::Idle, 0);
        assert!(wake_preempts(&realtime, &fair));
        assert!(wake_preempts(&fair, &idle));
        assert!(!wake_preempts(&idle, &fair));
        assert!(!wake_preempts(&fair, &fair));
    }

    #[test]
    fn a_tick_asks_for_the_cpu_once_the_current_thread_is_ahead() {
        let mut queue = RunQueue::new();
        let current = entity(0, Class::Fair, 0);
        assert!(!queue.tick_preempts(&current, 10 * SLICE_NS, 0));
        queue.enqueue(&entity(1, Class::Fair, 0));
        assert!(!queue.tick_preempts(&current, WAKE_GRANULARITY_NS, 0));
        assert!(queue.tick_preempts(&current, 2 * WAKE_GRANULARITY_NS, 0));
    }

    #[test]
    fn equal_threads_run_in_arrival_order() {
        let mut queue = RunQueue::new();
        for slot in 0..4 {
            queue.enqueue(&entity(slot, Class::Fair, 0));
        }
        let order: Vec<usize> = std::iter::from_fn(|| queue.pick(0))
            .map(Tid::slot)
            .collect();
        assert_eq!(order, [0, 1, 2, 3]);
    }

    #[test]
    fn a_reused_slot_has_a_new_name() {
        assert_ne!(Tid::new(3, 0), Tid::new(3, 1));
        assert_eq!(Tid::new(3, 1).slot(), 3);
    }
}
