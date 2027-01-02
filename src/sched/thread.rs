//! Kernel threads on core 0 (ADR 0003 step K2): the hardware side of
//! [`Dispatch`]. Kernel code is never preempted: a thread keeps the CPU until
//! it blocks, yields or exits. An interrupt only wakes.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

use super::arming;
use super::clock;
use super::context::{switch_to, Context};
use super::dispatch::{Alarm, Dispatch};
use super::kstack::{self, KStack, MAX_THREADS, NAME_BYTES};
use super::policy::{Class, Tid};
use super::wait::WaitQueue;
use crate::arch::cpu;
use crate::sync::spinlock::IrqSafeSpinlock;

/// Period of the tick the pre-thread main loop is driven by, in microseconds.
const TICK_US: u64 = 10_000;

type Entry = Box<dyn FnOnce() + Send>;

/// What a thread owns.
struct Thread {
    context: UnsafeCell<Context>,
    /// None for the boot thread, which keeps the boot stack.
    stack: Option<KStack>,
    stack_range: core::ops::Range<u64>,
    name: [u8; NAME_BYTES],
    entry: Option<Entry>,
}

/// Everything behind the scheduler lock.
pub(super) struct State {
    pub(super) dispatch: Dispatch,
    /// By table slot.
    threads: Vec<Option<Box<Thread>>>,
    /// Exited threads that have left their stacks.
    dead: Vec<Tid>,
    /// The thread the last switch took off the CPU.
    departed: Option<Tid>,
}

struct Scheduler {
    lock: IrqSafeSpinlock,
    state: UnsafeCell<Option<State>>,
}

// SAFETY: `state` is only reached through `with`, which holds `lock`.
unsafe impl Sync for Scheduler {}

static SCHEDULER: Scheduler = Scheduler {
    lock: IrqSafeSpinlock::new(),
    state: UnsafeCell::new(None),
};

/// Threads that have exited and wait for the reaper.
static DEAD: WaitQueue = WaitQueue::new();
/// Woken whenever a thread has been reaped.
static REAPED: WaitQueue = WaitQueue::new();

/// Run `work` on the scheduler state; None before [`init`]. `work` must not
/// switch, block or call back in here.
pub(super) fn with<R>(work: impl FnOnce(&mut State) -> R) -> Option<R> {
    let _guard = SCHEDULER.lock.lock();
    // SAFETY: the lock is held, IRQs are masked and `work` does not re-enter.
    unsafe { (*SCHEDULER.state.get()).as_mut() }.map(|state| {
        let result = work(state);
        arming::verify(state.dispatch.next_deadline());
        result
    })
}

/// Program the timer for the earliest alarm.
pub(super) fn program(state: &State) {
    arming::program(state.dispatch.next_deadline());
}

fn name_bytes(name: &str) -> [u8; NAME_BYTES] {
    let mut bytes = [0; NAME_BYTES];
    let length = name.len().min(NAME_BYTES);
    bytes[..length].copy_from_slice(&name.as_bytes()[..length]);
    bytes
}

/// Make the caller, on the boot stack, the first thread, and start the idle
/// and reaper threads. Call once, with the heap up.
pub fn init() {
    // Thread alarms need the interrupt, with or without the old loop's tick.
    enable_timer_interrupt();
    let core = crate::smp::current_core_id() as usize;
    super::watchdog::global().set_online(core, clock::nanos());
    let boot = Box::new(Thread {
        context: UnsafeCell::new(Context::default()),
        stack: None,
        stack_range: kstack::stack_of_core(core),
        name: name_bytes("main"),
        entry: None,
    });
    let mut dispatch = Dispatch::new(Class::Fair, 0);
    // Time before the threads existed is nobody's.
    dispatch.switch(clock::nanos());
    kstack::publish(0, &boot.name, boot.stack_range.clone());
    let state = State {
        dispatch,
        threads: alloc::vec![Some(boot)],
        dead: Vec::with_capacity(MAX_THREADS),
        departed: None,
    };
    {
        let _guard = SCHEDULER.lock.lock();
        // SAFETY: the lock is held.
        unsafe { *SCHEDULER.state.get() = Some(state) };
    }
    match create("idle", Class::Idle, 0, Box::new(idle)) {
        Some(tid) => with(|s| s.dispatch.set_idle(tid)),
        None => panic!("no memory for the idle thread"),
    };
    assert!(
        spawn("reaper", Class::Fair, 0, reap).is_some(),
        "no memory for the reaper"
    );
}

/// Make a thread that is not yet runnable.
fn create(name: &str, class: Class, nice: i8, entry: Entry) -> Option<Tid> {
    let tid = with(|s| s.dispatch.add(class, nice, MAX_THREADS))??;
    let Some(stack) = KStack::map(tid.slot()) else {
        with(|s| s.dispatch.remove(tid));
        return None;
    };
    let stack_range = stack.range();
    let mut thread = Box::new(Thread {
        context: UnsafeCell::new(Context::default()),
        stack: Some(stack),
        stack_range: stack_range.clone(),
        name: name_bytes(name),
        entry: Some(entry),
    });
    let argument = core::ptr::addr_of_mut!(*thread) as u64;
    thread.context = UnsafeCell::new(Context::entering(argument, stack_range.end));
    with(|s| {
        if s.threads.len() <= tid.slot() {
            s.threads.resize_with(tid.slot() + 1, || None);
            let slots = s.threads.len();
            s.dead.reserve(slots.saturating_sub(s.dead.len()));
        }
        s.threads[tid.slot()] = Some(thread);
    })?;
    Some(tid)
}

/// Start a kernel thread. None when there is no memory or no table slot.
pub fn spawn(
    name: &str,
    class: Class,
    nice: i8,
    body: impl FnOnce() + Send + 'static,
) -> Option<Tid> {
    let tid = create(name, class, nice, Box::new(body))?;
    with(|s| s.dispatch.start(tid))?;
    Some(tid)
}

/// The calling thread.
#[must_use]
pub fn current() -> Option<Tid> {
    with(|s| s.dispatch.current())
}

/// First code of a new thread, entered from the trampoline with IRQs masked.
pub(super) extern "C" fn thread_start(thread: u64) -> ! {
    finish_switch();
    // SAFETY: `thread` is the boxed Thread that `create` made for this stack;
    // only this thread touches `entry`.
    let entry = unsafe { (*(thread as *mut Thread)).entry.take() };
    cpu::enable_irqs();
    if let Some(body) = entry {
        body();
    }
    exit()
}

/// Choose the next thread and hand over what `switch_to` needs.
fn hand_over(state: &mut State) -> Option<(*mut Context, *const Context)> {
    let now_ns = clock::nanos();
    let switch = state.dispatch.switch(now_ns)?;
    // `Dispatch::switch` arms `Alarm::RtBudget` in nanoseconds; convert it to
    // CNTPCT ticks so it shares the same unit as `Wake`/`Tick` alarms.
    if let Some(end_ns) = state.dispatch.rt_window_end() {
        let wait_ns = end_ns.saturating_sub(now_ns);
        let wait_ticks = clock::ticks_in_us(wait_ns.div_ceil(1_000));
        state.dispatch.disarm(Alarm::RtBudget);
        state
            .dispatch
            .arm(clock::ticks().saturating_add(wait_ticks), Alarm::RtBudget);
    }
    state.departed = Some(switch.prev);
    // The reaper frees an entry only after its thread has left the CPU.
    let entry = |tid: Tid| state.threads[tid.slot()].as_ref();
    let (Some(prev), Some(next)) = (entry(switch.prev), entry(switch.next)) else {
        panic!("switch to or from a thread without a table entry");
    };
    let prev = prev.context.get();
    kstack::publish(switch.next.number(), &next.name, next.stack_range.clone());
    Some((prev, next.context.get()))
}

/// Give up the CPU: the current thread is requeued, parked or dropped as its
/// state says. Its DAIF is restored when it runs again.
pub(super) fn switch_away() {
    let daif = cpu::irq_save();
    if let Some(Some((prev, next))) = with(hand_over) {
        // SAFETY: IRQs are masked, `prev` belongs to the running thread, and
        // both live in boxes that stay until the reaper frees an exited one,
        // which it can only do after this switch.
        unsafe { switch_to(prev, next) };
        finish_switch();
    }
    cpu::irq_restore(daif);
}

/// On the new stack: clear `on_cpu` on the predecessor and hand an exited
/// predecessor to the reaper.
fn finish_switch() {
    let exited = with(|s| {
        let departed = s.departed.take()?;
        s.dispatch.finish_switch(departed);
        s.dispatch
            .has_exited(departed)
            .then(|| s.dead.push(departed))
    });
    if exited.flatten().is_some() {
        DEAD.wake_one();
    }
}

/// Let other ready threads run.
pub fn yield_now() {
    switch_away();
}

/// End the calling thread.
pub fn exit() -> ! {
    cpu::disable_irqs();
    with(|s| s.dispatch.exit_current());
    switch_away();
    unreachable!("an exited thread was resumed")
}

/// Block until `tid` has exited and its stack is free.
pub fn join(tid: Tid) {
    REAPED.wait_until(|| with(|s| !s.dispatch.exists(tid)).unwrap_or(true));
}

/// Tell `tid` to end: its interruptible waits return `Interrupted`.
pub fn kill(tid: Tid) {
    with(|s| s.dispatch.kill(tid));
}

fn idle() {
    loop {
        // Masked from the check to the `wfi`: an interrupt that arrives in
        // between stays pending and ends the `wfi` at once.
        let daif = cpu::irq_save();
        if with(|s| s.dispatch.has_ready(clock::nanos())) == Some(true) {
            cpu::irq_restore(daif);
            switch_away();
            continue;
        }
        cpu::wfi();
        cpu::irq_restore(daif);
    }
}

fn reap() {
    loop {
        DEAD.wait_until(|| with(|s| !s.dead.is_empty()) == Some(true));
        while let Some((tid, thread)) = with(take_dead).flatten() {
            // Unmapped outside the lock and before the slot is free, so that
            // no new thread maps the same window slot meanwhile.
            drop(thread);
            with(|s| s.dispatch.remove(tid));
            REAPED.wake_all();
        }
    }
}

fn take_dead(state: &mut State) -> Option<(Tid, Option<Box<Thread>>)> {
    let tid = state.dead.pop()?;
    Some((tid, state.threads[tid.slot()].take()))
}

/// Let the timer's interrupt through the GIC.
fn enable_timer_interrupt() {
    use crate::arch::exception::TIMER_PPI;
    use crate::arch::gic::{Gic, IntId};
    /// Level triggered, as the generic timer is.
    const LEVEL: u32 = 0b00;
    // SAFETY: configures this core's private timer interrupt. A priority mask
    // of 0xFF lets every priority through (QEMU resets it to 0).
    unsafe {
        Gic::enable_ppi(TIMER_PPI);
        Gic::set_priority(IntId(TIMER_PPI), 0);
        Gic::set_config(IntId(TIMER_PPI), LEVEL);
        Gic::set_priority_mask(0xFF);
    }
}

/// Set the timer again from the queue.
pub(super) fn reprogram() {
    with(|s| program(s));
}

/// Stop the periodic tick; thread alarms go on.
pub fn stop_tick() {
    with(|s| {
        s.dispatch.disarm(Alarm::Tick);
        program(s);
    });
}

/// Start the periodic tick, the first one `first_us` from now.
pub fn start_tick(first_us: u64) {
    with(|s| {
        let at = clock::ticks() + clock::ticks_in_us(first_us);
        s.dispatch.arm(at, Alarm::Tick);
        program(s);
    });
}

/// Send a GIC SGI reschedule interrupt to `target_core` when it differs from
/// the current core so idle secondary cores wake from `wfi` immediately.
#[inline]
pub fn send_resched_ipi(target_core: usize) {
    if target_core >= super::smp_rq::MAX_CORES {
        return;
    }
    let current = crate::smp::current_core_id() as usize;
    if target_core != current && crate::smp::is_core_online(target_core) {
        crate::smp::ipi::send_reschedule(target_core as u64);
    }
}

/// The timer interrupt: wake what is due and set the timer again. True when
/// the periodic tick was among it.
pub fn on_timer_irq(taken: u64) -> bool {
    let core = crate::smp::current_core_id() as usize;
    let now_ns = clock::nanos();
    super::watchdog::global().record(core, now_ns, 0, 0, 0);
    if let Some(report) = super::watchdog::global().check_other_cores(
        core,
        now_ns,
        super::watchdog::LOCKUP_TIMEOUT_NS,
    ) {
        crate::println!(
            "[watchdog] core {} lockup: thread={} silent_ms={} last_pc={:#x} last_lr={:#x}",
            report.core_id,
            report.last_tid,
            report.silent_ns / 1_000_000,
            report.last_pc,
            report.last_lr
        );
    }
    let tick = with(|s| {
        let now = clock::ticks();
        let mut tick = false;
        while let Some(alarm) = s.dispatch.expire(now) {
            if let Alarm::Wake(tid) = alarm {
                arming::record_wake(tid.slot(), taken);
            }
            if alarm == Alarm::Tick {
                tick = true;
                s.dispatch
                    .arm(now + clock::ticks_in_us(TICK_US), Alarm::Tick);
            }
        }
        program(s);
        tick
    });
    tick.unwrap_or_else(|| {
        clock::set(None);
        false
    })
}
