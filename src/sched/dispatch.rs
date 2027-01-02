//! Every decision of one core's scheduler, without the hardware (ADR 0003 step
//! K2): the thread states, the run queue, the wait queues' contents and the
//! alarms. `sched::thread` carries the decisions out under one lock.
//!
//! Only [`Dispatch::add`] allocates (besides a waiter list that grows in
//! [`Dispatch::prepare_wait`], in thread context), so an interrupt handler may
//! wake threads.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use super::policy::{Class, Entity, RunQueue, Tid};
use super::timerq::TimerQueue;
use super::waitstate::{Leave, Life, RunState, Wake};

/// The sleepers of one wait queue, oldest first.
pub type Waiters = VecDeque<Tid>;

/// What a deadline is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Alarm {
    /// The periodic tick of the pre-thread main loop.
    Tick,
    /// A thread's timeout.
    Wake(Tid),
    /// End of a throttled realtime budget window.
    RtBudget,
}

/// The CPU changes hands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switch {
    /// The thread that leaves.
    pub prev: Tid,
    /// The thread that runs now.
    pub next: Tid,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    life: Life,
    entity: Entity,
    /// True while a core is running this thread or still saving its registers
    /// inside `switch_to`; cleared by [`Dispatch::finish_switch`].
    on_cpu: bool,
}

/// The scheduler state of one core.
pub struct Dispatch {
    slots: Vec<Option<Slot>>,
    generations: Vec<u16>,
    run: RunQueue,
    alarms: TimerQueue<Alarm>,
    current: Tid,
    idle: Option<Tid>,
    switched_at: u64,
}

impl Dispatch {
    /// A scheduler whose only thread is the caller, which is on the CPU.
    #[must_use]
    pub fn new(class: Class, nice: i8) -> Self {
        let boot = Tid::new(0, 0);
        let slot = Slot {
            life: Life::running(),
            entity: Entity::new(boot, class, nice),
            on_cpu: true,
        };
        let mut dispatch = Self {
            slots: alloc::vec![Some(slot)],
            generations: alloc::vec![0],
            run: RunQueue::new(),
            alarms: TimerQueue::new(),
            current: boot,
            idle: None,
            switched_at: 0,
        };
        dispatch.reserve();
        dispatch
    }

    /// The thread on the CPU.
    #[must_use]
    pub const fn current(&self) -> Tid {
        self.current
    }

    /// Room for every slot in the queues, so that wakes never allocate.
    fn reserve(&mut self) {
        let threads = self.slots.len() + 1;
        self.run.reserve(threads);
        self.alarms.reserve(threads);
    }

    /// The table slot a new thread would get.
    fn free_slot(&self) -> usize {
        self.slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.slots.len())
    }

    /// Enter a new thread, not yet runnable, in the lowest free slot below
    /// `limit`.
    pub fn add(&mut self, class: Class, nice: i8, limit: usize) -> Option<Tid> {
        let index = self.free_slot();
        if index >= limit {
            return None;
        }
        if index == self.slots.len() {
            self.slots.push(None);
            self.generations.push(0);
            self.reserve();
        }
        let tid = Tid::new(u16::try_from(index).ok()?, self.generations[index]);
        self.slots[index] = Some(Slot {
            life: Life::ready(),
            entity: Entity::new(tid, class, nice),
            on_cpu: false,
        });
        Some(tid)
    }

    /// Make an added thread runnable.
    pub fn start(&mut self, tid: Tid) {
        let Some(slot) = find(&mut self.slots, tid) else {
            return;
        };
        self.run.place_woken(&mut slot.entity);
        self.run.enqueue(&slot.entity);
    }

    /// `tid` is what runs when nothing else can; it is never queued.
    pub fn set_idle(&mut self, tid: Tid) {
        self.idle = Some(tid);
    }

    /// True while `tid` has a table slot.
    #[must_use]
    pub fn exists(&self, tid: Tid) -> bool {
        matches!(self.slots.get(tid.slot()), Some(Some(slot)) if slot.entity.tid == tid)
    }

    /// Free the slot of a thread that has exited and left the CPU.
    pub fn remove(&mut self, tid: Tid) {
        let on_cpu = find(&mut self.slots, tid).is_some_and(|slot| slot.on_cpu);
        if self.exists(tid) && tid != self.current && !on_cpu {
            self.alarms.cancel(Alarm::Wake(tid));
            self.slots[tid.slot()] = None;
            self.generations[tid.slot()] = self.generations[tid.slot()].wrapping_add(1);
        }
    }

    /// Mark `prev` as completely off the CPU after `switch_to` has saved its
    /// registers (required for K2b SMP safety).
    pub fn finish_switch(&mut self, prev: Tid) {
        if let Some(slot) = find(&mut self.slots, prev) {
            slot.on_cpu = false;
        }
    }

    fn current_slot(&mut self) -> Option<&mut Slot> {
        find(&mut self.slots, self.current)
    }

    /// Mark the current thread asleep and queue it, *before* it tests the
    /// condition it waits for: a wake from now on is not lost.
    pub fn prepare_wait(&mut self, waiters: &mut Waiters, interruptible: bool) {
        let tid = self.current;
        if let Some(slot) = self.current_slot() {
            slot.life.prepare_sleep(interruptible);
            waiters.push_back(tid);
        }
    }

    /// The current thread stops waiting, woken or not.
    pub fn finish_wait(&mut self, waiters: &mut Waiters) {
        let tid = self.current;
        waiters.retain(|&waiter| waiter != tid);
        self.alarms.cancel(Alarm::Wake(tid));
        if let Some(slot) = self.current_slot() {
            if matches!(slot.life.state(), RunState::Sleeping { .. }) {
                slot.life.cancel_sleep();
            }
        }
    }

    fn apply(&mut self, tid: Tid, event: impl FnOnce(&mut Life, bool) -> Wake) -> Wake {
        let on_cpu = tid == self.current;
        let Some(slot) = find(&mut self.slots, tid) else {
            return Wake::Ignored;
        };
        let wake = event(&mut slot.life, on_cpu);
        if wake == Wake::Enqueue {
            self.run.place_woken(&mut slot.entity);
            self.run.enqueue(&slot.entity);
        }
        wake
    }

    /// Wake `tid` if it sleeps.
    pub fn wake(&mut self, tid: Tid) -> bool {
        self.apply(tid, Life::wake) != Wake::Ignored
    }

    /// Wake the oldest sleeper of `waiters`, returning its [`Tid`].
    pub fn wake_one_tid(&mut self, waiters: &mut Waiters) -> Option<Tid> {
        while let Some(tid) = waiters.pop_front() {
            if self.wake(tid) {
                return Some(tid);
            }
        }
        None
    }

    /// Wake the oldest sleeper of `waiters`; false when there was none.
    pub fn wake_one(&mut self, waiters: &mut Waiters) -> bool {
        self.wake_one_tid(waiters).is_some()
    }

    /// Wake every sleeper of `waiters`.
    pub fn wake_all(&mut self, waiters: &mut Waiters) {
        while self.wake_one(waiters) {}
    }

    /// Tell `tid` to end; an interruptible sleep is cut short.
    pub fn kill(&mut self, tid: Tid) {
        self.apply(tid, Life::kill);
    }

    /// True once the current thread has been told to end.
    #[must_use]
    pub fn current_killed(&mut self) -> bool {
        self.current_slot().is_some_and(|slot| slot.life.killed())
    }

    /// The current thread ends; the next [`Dispatch::switch`] drops it.
    pub fn exit_current(&mut self) {
        if let Some(slot) = self.current_slot() {
            slot.life.exit();
        }
    }

    /// True when `tid` has finished.
    #[must_use]
    pub fn has_exited(&self, tid: Tid) -> bool {
        matches!(self.slots.get(tid.slot()), Some(Some(slot))
            if slot.entity.tid == tid && slot.life.state() == RunState::Exited)
    }

    /// Give up the CPU at time `now` (nanoseconds): requeue, park or drop the
    /// current thread and pick the next. None when the current thread goes on.
    pub fn switch(&mut self, now: u64) -> Option<Switch> {
        let prev = self.current;
        let ran = now.saturating_sub(self.switched_at);
        self.switched_at = now;
        let is_idle = self.idle == Some(prev);
        if let Some(slot) = find(&mut self.slots, prev) {
            self.run.charge(&mut slot.entity, ran, now);
            if slot.life.switch_out() == Leave::Requeue && !is_idle {
                self.run.enqueue(&slot.entity);
            }
        }
        let next = self.run.pick(now).or(self.idle)?;
        if let Some(end) = self.run.rt_window_end() {
            self.alarms.arm(end, Alarm::RtBudget);
        }
        if let Some(slot) = find(&mut self.slots, next) {
            slot.life.switch_in();
            slot.on_cpu = true;
        }
        self.current = next;
        (next != prev).then_some(Switch { prev, next })
    }

    /// True when a thread is waiting for the CPU.
    #[must_use]
    pub fn has_ready(&mut self, now: u64) -> bool {
        self.run.has_work(now)
    }

    /// Nanosecond end of the throttled realtime budget window, if any.
    #[must_use]
    pub fn rt_window_end(&self) -> Option<u64> {
        self.run.rt_window_end()
    }

    /// Set a deadline.
    pub fn arm(&mut self, deadline: u64, alarm: Alarm) {
        self.alarms.arm(deadline, alarm);
    }

    /// Forget a deadline.
    pub fn disarm(&mut self, alarm: Alarm) {
        self.alarms.cancel(alarm);
    }

    /// The earliest deadline, which the hardware timer must be set to.
    #[must_use]
    pub fn next_deadline(&self) -> Option<u64> {
        self.alarms.next_deadline()
    }

    /// Take one alarm that is due, waking its thread.
    pub fn expire(&mut self, now: u64) -> Option<Alarm> {
        let alarm = self.alarms.pop_due(now)?;
        if let Alarm::Wake(tid) = alarm {
            self.wake(tid);
        }
        Some(alarm)
    }
}

fn find(slots: &mut [Option<Slot>], tid: Tid) -> Option<&mut Slot> {
    slots
        .get_mut(tid.slot())?
        .as_mut()
        .filter(|slot| slot.entity.tid == tid)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: usize = 8;

    /// A boot thread, an idle thread and one started worker.
    fn three() -> (Dispatch, Tid, Tid, Tid) {
        let mut d = Dispatch::new(Class::Fair, 0);
        let boot = d.current();
        let idle = d.add(Class::Idle, 0, LIMIT).unwrap();
        d.set_idle(idle);
        let worker = d.add(Class::Fair, 0, LIMIT).unwrap();
        d.start(worker);
        (d, boot, idle, worker)
    }

    #[test]
    fn a_wake_between_the_test_and_the_switch_is_not_lost() {
        let (mut d, boot, _, worker) = three();
        let mut waiters = Waiters::new();
        d.prepare_wait(&mut waiters, false);
        // The condition was false; an interrupt makes it true and wakes.
        assert!(d.wake_one(&mut waiters));
        let switch = d.switch(10).unwrap();
        assert_eq!(
            switch,
            Switch {
                prev: boot,
                next: worker
            }
        );
        d.exit_current();
        assert_eq!(d.switch(20).unwrap().next, boot, "the sleeper was requeued");
    }

    #[test]
    fn a_parked_thread_runs_only_after_its_wake() {
        let (mut d, boot, idle, worker) = three();
        let mut waiters = Waiters::new();
        d.prepare_wait(&mut waiters, false);
        assert_eq!(d.switch(10).unwrap().next, worker);
        d.exit_current();
        assert_eq!(d.switch(20).unwrap().next, idle);
        assert_eq!(d.switch(30), None);
        assert!(d.wake_one(&mut waiters));
        assert_eq!(
            d.switch(40).unwrap(),
            Switch {
                prev: idle,
                next: boot
            }
        );
    }

    #[test]
    fn finishing_a_wait_leaves_the_queue_and_stays_running() {
        let (mut d, _, _, worker) = three();
        let mut waiters = Waiters::new();
        d.prepare_wait(&mut waiters, false);
        d.finish_wait(&mut waiters);
        assert!(waiters.is_empty());
        assert_eq!(d.switch(10).unwrap().next, worker);
        d.exit_current();
        assert!(d.switch(20).is_some(), "the boot thread was still runnable");
    }

    #[test]
    fn an_earlier_deadline_becomes_the_next_one() {
        let (mut d, ..) = three();
        d.arm(1000, Alarm::Tick);
        d.arm(10, Alarm::Wake(d.current()));
        assert_eq!(d.next_deadline(), Some(10));
        assert_eq!(d.expire(5), None);
        assert_eq!(d.expire(10), Some(Alarm::Wake(Tid::new(0, 0))));
        assert_eq!(d.next_deadline(), Some(1000));
    }

    #[test]
    fn an_expired_alarm_wakes_its_parked_thread() {
        let (mut d, boot, _, worker) = three();
        let mut waiters = Waiters::new();
        d.prepare_wait(&mut waiters, false);
        d.arm(100, Alarm::Wake(boot));
        assert_eq!(d.switch(1).unwrap().next, worker);
        assert!(d.expire(100).is_some());
        assert_eq!(d.switch(101).unwrap().next, boot);
    }

    #[test]
    fn a_kill_wakes_only_an_interruptible_sleeper() {
        for (interruptible, runs_again) in [(true, true), (false, false)] {
            let (mut d, boot, _, worker) = three();
            let mut waiters = Waiters::new();
            d.prepare_wait(&mut waiters, interruptible);
            d.switch(1);
            d.kill(boot);
            assert_eq!(d.has_ready(2), runs_again);
            assert_eq!(d.current(), worker);
        }
    }

    #[test]
    fn a_reused_slot_gets_a_new_name() {
        let (mut d, _, _, worker) = three();
        d.switch(1);
        d.wake(Tid::new(0, 0));
        d.exit_current();
        assert!(d.has_exited(worker));
        d.switch(2);
        d.finish_switch(worker);
        d.remove(worker);
        let next = d.add(Class::Fair, 0, LIMIT).unwrap();
        assert_eq!(next.slot(), worker.slot());
        assert_ne!(next, worker);
        assert!(!d.exists(worker));
    }

    #[test]
    fn the_table_stops_at_its_limit() {
        let (mut d, ..) = three();
        assert_eq!(d.add(Class::Fair, 0, 3), None);
    }

    #[test]
    fn remove_waits_until_finish_switch_clears_on_cpu() {
        let (mut d, boot, _, worker) = three();
        d.switch(1);
        assert_eq!(d.current(), worker);
        d.exit_current();
        d.switch(2);
        assert_eq!(d.current(), boot);
        // Before finish_switch, worker is still marked on_cpu and cannot be removed.
        d.remove(worker);
        assert!(d.exists(worker));
        d.finish_switch(worker);
        d.remove(worker);
        assert!(!d.exists(worker));
    }

    #[test]
    fn throttled_realtime_thread_arms_rt_budget_alarm() {
        let mut d = Dispatch::new(Class::Realtime, 0);
        let idle = d.add(Class::Idle, 0, LIMIT).unwrap();
        d.set_idle(idle);
        // Run RT thread for 850 ms (> 800 ms budget) and yield.
        let switch = d.switch(850_000_000).unwrap();
        assert_eq!(switch.next, idle);
        assert_eq!(d.next_deadline(), Some(1_000_000_000));
        assert_eq!(d.expire(1_000_000_000), Some(Alarm::RtBudget));
        assert_eq!(d.switch(1_000_000_000).unwrap().next, switch.prev);
    }
}
