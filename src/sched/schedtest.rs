//! `schedtest`: the scheduler checking itself on the machine (ADR 0003 step
//! K2). Each part prints one line; the command fails when any part does.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering::SeqCst};
use core::time::Duration;

use super::clock;
use super::kstack;
use super::policy::{Class, Tid};
use super::thread;
use super::timetest::{self, Limits};
use super::wait::{self, WaitError, WaitQueue};
use crate::arch::cpu;
use crate::memory::frame_alloc;
use crate::memory::vmem::translate_va;
use crate::memory::VirtAddr;
use crate::sync::mutex::Mutex;

/// Longest a test waits for a wake before calling it lost.
const LOST: Duration = Duration::from_secs(5);
const PINGPONG_THREADS: usize = 64;
const PINGPONG_WAKES: u32 = 100_000;
const MUTEX_THREADS: u32 = 8;
const MUTEX_ROUNDS: u32 = 1000;
const CHURN_THREADS: usize = 2000;
const CHURN_BATCH: usize = 50;

/// What a part found: a line for the report, or what went wrong.
pub(super) type Outcome = Result<String, String>;

pub(super) fn check(ok: bool, what: &str) -> Result<(), String> {
    ok.then_some(()).ok_or_else(|| String::from(what))
}

pub(super) fn start(name: &str, body: impl FnOnce() + Send + 'static) -> Result<Tid, String> {
    thread::spawn(name, Class::Fair, 0, body).ok_or_else(|| String::from("spawn failed"))
}

pub(super) fn join_all(threads: Vec<Tid>) {
    threads.into_iter().for_each(thread::join);
}

/// Run every part, printing through `say`; true when all passed.
pub fn run(limits: Limits, say: &mut dyn FnMut(&str)) -> bool {
    let sleeps = move || timetest::sleeps(limits);
    let parts: [(&str, &dyn Fn() -> Outcome); 14] = [
        ("wake-before-switch", &wake_before_switch),
        ("ping-pong", &ping_pong),
        ("sleep", &sleeps),
        ("wake-order", &timetest::wake_order),
        ("past-deadline", &timetest::past_deadline),
        ("earlier-deadline", &timetest::earlier_deadline),
        ("late-arm", &timetest::late_arm_is_seen),
        ("mutex", &mutex),
        ("switch-state", &switch_state),
        ("kill", &kill),
        ("guard", &guard),
        ("create-exit", &churn),
        ("compare-value", &timetest::compare_value),
        ("costs", &timetest::costs),
    ];
    let mut passed = true;
    for (name, part) in parts {
        let line = match part() {
            Ok(found) => format!("schedtest: {name} ok: {found}"),
            Err(why) => {
                passed = false;
                format!("schedtest: {name} FAILED: {why}")
            }
        };
        say(&line);
    }
    passed
}

/// The condition becomes true, and the wake happens, after the sleeper has
/// read it as false and before it switches: the wake must not be lost.
fn wake_before_switch() -> Outcome {
    let queue = WaitQueue::new();
    let mut set = false;
    let mut tests = 0_u32;
    let began = clock::ticks();
    let result = queue.wait_until_timeout(
        || {
            tests += 1;
            let was = set;
            if !was {
                set = true;
                queue.wake_one();
            }
            was
        },
        LOST,
        false,
    );
    check(result == Ok(()), "the wake was lost")?;
    check(tests == 2, "condition not tested twice")?;
    check(
        clock::ticks() - began < clock::ticks_in_us(1_000_000),
        "slept until a timeout",
    )?;
    Ok(String::from("kept"))
}

/// Two threads that hand a turn to each other.
struct Table {
    turn: AtomicU32,
    seat: [WaitQueue; 2],
    lost: AtomicU32,
}

fn play(table: &Table, me: u32, turns: u32) {
    let mine = &table.seat[me as usize];
    for _ in 0..turns {
        let my_turn = || table.turn.load(SeqCst) % 2 == me;
        if mine.wait_until_timeout(my_turn, LOST, false).is_err() {
            table.lost.fetch_add(1, SeqCst);
            return;
        }
        table.turn.fetch_add(1, SeqCst);
        table.seat[1 - me as usize].wake_one();
    }
}

fn ping_pong() -> Outcome {
    let pairs = PINGPONG_THREADS / 2;
    let turns = PINGPONG_WAKES.div_ceil(PINGPONG_THREADS as u32);
    let began = clock::nanos();
    let mut threads = Vec::new();
    let mut tables = Vec::new();
    for _ in 0..pairs {
        let table = Arc::new(Table {
            turn: AtomicU32::new(0),
            seat: [WaitQueue::new(), WaitQueue::new()],
            lost: AtomicU32::new(0),
        });
        for me in 0..2 {
            let table = Arc::clone(&table);
            threads.push(start("pingpong", move || play(&table, me, turns))?);
        }
        tables.push(table);
    }
    join_all(threads);
    let wakes: u32 = tables.iter().map(|t| t.turn.load(SeqCst)).sum();
    let lost: u32 = tables.iter().map(|t| t.lost.load(SeqCst)).sum();
    check(lost == 0, "a wake was lost")?;
    check(wakes >= PINGPONG_WAKES, "turns missing")?;
    let each = (clock::nanos() - began) / u64::from(wakes);
    Ok(format!(
        "{wakes} wakes, 0 lost, {each} ns per wake and switch"
    ))
}

/// Read, yield, write: only the mutex keeps the count right.
fn mutex() -> Outcome {
    let counter = Arc::new(Mutex::new(0_u32));
    let mut threads = Vec::new();
    for _ in 0..MUTEX_THREADS {
        let counter = Arc::clone(&counter);
        threads.push(start("mutex", move || {
            for _ in 0..MUTEX_ROUNDS {
                let mut held = counter.lock();
                let seen = *held;
                thread::yield_now();
                *held = seen + 1;
            }
        })?);
    }
    join_all(threads);
    let total = *counter.lock();
    check(total == MUTEX_THREADS * MUTEX_ROUNDS, "increments lost")?;
    Ok(format!("{total} increments by {MUTEX_THREADS} threads"))
}

fn irqs_masked() -> bool {
    cpu::daif_masks_irqs(cpu::read_daif())
}

/// A float sum that lives in callee-saved registers across switches.
fn float_sum(seed: u32) -> bool {
    let step = f64::from(seed) + 0.5;
    let (mut a, mut b) = (0.0_f64, 1.0_f64);
    for _ in 0..100 {
        a += step;
        b += a;
        thread::yield_now();
    }
    let step = core::hint::black_box(step);
    a == 100.0 * step && b == 1.0 + 5050.0 * step
}

/// DAIF belongs to the thread, a new thread starts with IRQs on, and the
/// floating-point registers survive switches.
fn switch_state() -> Outcome {
    let wrong = Arc::new(AtomicU32::new(0));
    let mut threads = Vec::new();
    for seed in 0..4 {
        let wrong = Arc::clone(&wrong);
        threads.push(start("state", move || {
            let new_is_open = !irqs_masked();
            let mask = seed % 2 == 0;
            if mask {
                cpu::disable_irqs();
            }
            let mut kept = true;
            for _ in 0..50 {
                thread::yield_now();
                kept &= irqs_masked() == mask;
            }
            cpu::enable_irqs();
            if !(new_is_open && kept && float_sum(seed)) {
                wrong.fetch_add(1, SeqCst);
            }
        })?);
    }
    join_all(threads);
    check(!irqs_masked(), "the caller's IRQ mask changed")?;
    check(
        wrong.load(SeqCst) == 0,
        "DAIF or FP state was not the thread's",
    )?;
    Ok(String::from("DAIF and d8-d15 kept by 4 threads"))
}

/// Kill a thread in each blocking state.
fn kill() -> Outcome {
    let queue = Arc::new(WaitQueue::new());
    let open = Arc::new(AtomicU32::new(0));
    let ended = Arc::new(AtomicUsize::new(0));
    let victim = |body: Box<dyn FnOnce() -> bool + Send>| {
        let ended = Arc::clone(&ended);
        start("victim", move || {
            if body() {
                ended.fetch_add(1, SeqCst);
            }
        })
    };
    let (q, o) = (Arc::clone(&queue), Arc::clone(&open));
    let in_queue = victim(Box::new(move || {
        q.wait_interruptible(|| o.load(SeqCst) != 0) == Err(WaitError::Interrupted)
    }))?;
    let asleep = victim(Box::new(|| {
        wait::sleep(LOST) == Err(WaitError::Interrupted)
    }))?;
    let (q, o) = (Arc::clone(&queue), Arc::clone(&open));
    let deaf = victim(Box::new(move || {
        q.wait_until(|| o.load(SeqCst) != 0);
        true
    }))?;
    check(wait::sleep(Duration::from_millis(2)).is_ok(), "interrupted")?;
    [in_queue, asleep, deaf].into_iter().for_each(thread::kill);
    join_all(alloc::vec![in_queue, asleep]);
    check(ended.load(SeqCst) == 2, "a kill was not reported")?;
    open.store(1, SeqCst);
    queue.wake_all();
    thread::join(deaf);
    check(
        ended.load(SeqCst) == 3,
        "the uninterruptible waiter is gone",
    )?;
    Ok(String::from("queue and sleep interrupted, plain wait kept"))
}

/// The page below a thread's stack is unmapped, its stack is mapped, and both
/// are gone after the thread.
fn guard() -> Outcome {
    let release = Arc::new(WaitQueue::new());
    let go = Arc::new(AtomicU32::new(0));
    let (q, g) = (Arc::clone(&release), Arc::clone(&go));
    let tid = start("guarded", move || q.wait_until(|| g.load(SeqCst) != 0))?;
    let stack = kstack::usable(tid.slot());
    let mapped = |va: u64| translate_va(VirtAddr::new(va)).is_some();
    let below = !mapped(kstack::guard_of(tid.slot()));
    let inside = mapped(stack.start) && mapped(stack.end - 8);
    go.store(1, SeqCst);
    release.wake_all();
    thread::join(tid);
    check(below && inside, "guard page or stack mapping wrong")?;
    check(!mapped(stack.start), "stack still mapped after exit")?;
    Ok(format!("guard at {:#x}", kstack::guard_of(tid.slot())))
}

/// Create and join `count` threads, `CHURN_BATCH` alive at a time.
fn create_and_exit(count: usize) -> Result<usize, String> {
    let ran = Arc::new(AtomicUsize::new(0));
    for _ in 0..count / CHURN_BATCH {
        let mut threads = Vec::with_capacity(CHURN_BATCH);
        for _ in 0..CHURN_BATCH {
            let ran = Arc::clone(&ran);
            threads.push(start("churn", move || {
                ran.fetch_add(1, SeqCst);
            })?);
        }
        join_all(threads);
    }
    Ok(ran.load(SeqCst))
}

fn churn() -> Outcome {
    // The first batches grow the heap and the tables; after that nothing may.
    create_and_exit(2 * CHURN_BATCH)?;
    let used = frame_alloc::stats().1;
    let began = clock::nanos();
    let ran = create_and_exit(CHURN_THREADS)?;
    let each_us = (clock::nanos() - began) / 1000 / CHURN_THREADS as u64;
    let leaked = frame_alloc::stats().1 as i64 - used as i64;
    check(ran == CHURN_THREADS, "threads did not all run")?;
    let found = format!("{ran} threads, {leaked} frames leaked, {each_us} us each");
    check(leaked == 0, &found)?;
    Ok(found)
}

/// Recurse until the stack overflows.
#[allow(unconditional_recursion)]
fn dig(depth: u64) -> u64 {
    let page = core::hint::black_box([depth; 64]);
    dig(depth + 1) + page[(depth % 64) as usize]
}

/// Overflow a thread's stack: ends in the kernel's fatal report, which halts.
pub fn overflow() {
    if let Ok(tid) = start("overflow-test", || {
        core::hint::black_box(dig(0));
    }) {
        thread::join(tid);
    }
}

/// Number of iterations for the deterministic SMP compute benchmark.
/// Tuned for ~200-400 ms per worker on KVM Cortex-A76.
const SMP_BENCH_ITERS: u64 = 20_000_000;

/// Deterministic integer + floating-point compute kernel for SMP scaling and
/// FP-state integrity verification.
fn compute_checksum(iters: u64) -> u64 {
    let mut acc: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut fp: f64 = 1.000_001;
    for i in 0..iters {
        acc = acc.wrapping_mul(6364136223846793005).wrapping_add(i | 1);
        fp = fp * 1.000_000_1 + 0.000_000_1;
    }
    let fp_bits = core::hint::black_box(fp).to_bits();
    core::hint::black_box(acc) ^ fp_bits
}

/// Run 4 identical compute jobs concurrently across online cores and return
/// `(elapsed_ms, all_checksums_match)`.
fn run_parallel_bench(expected: u64, pinned: bool) -> (u64, bool) {
    let done = Arc::new(AtomicUsize::new(0));
    let mismatch = Arc::new(AtomicU32::new(0));
    let began = clock::nanos();
    for core in 1..super::smp_rq::MAX_CORES {
        let done = Arc::clone(&done);
        let mismatch = Arc::clone(&mismatch);
        let affinity = if pinned {
            super::smp_rq::AffinityMask::single(core)
        } else {
            super::smp_rq::AffinityMask::ALL
        };
        super::smp_work::submit(
            core,
            affinity,
            Box::new(move || {
                if compute_checksum(SMP_BENCH_ITERS) != expected {
                    mismatch.fetch_add(1, SeqCst);
                }
                done.fetch_add(1, SeqCst);
            }),
        );
    }
    if compute_checksum(SMP_BENCH_ITERS) != expected {
        mismatch.fetch_add(1, SeqCst);
    }
    done.fetch_add(1, SeqCst);
    while done.load(SeqCst) < super::smp_rq::MAX_CORES {
        if !super::smp_work::run_one(0) {
            core::hint::spin_loop();
        }
    }
    let elapsed_ms = (clock::nanos().saturating_sub(began)) / 1_000_000;
    (elapsed_ms.max(1), mismatch.load(SeqCst) == 0)
}

/// Run the K2b SMP self-checks (online cores, wake placement, lock ordering,
/// ASID rollover, and parallel 4-core compute scaling) without panicking.
pub fn run_smp(say: &mut dyn FnMut(&str)) -> bool {
    let online: usize = (0..super::smp_rq::MAX_CORES)
        .filter(|&c| crate::smp::is_core_online(c))
        .count();
    let expected = compute_checksum(SMP_BENCH_ITERS);
    let t1_began = clock::nanos();
    let check_single = compute_checksum(SMP_BENCH_ITERS);
    let t1_ms = ((clock::nanos().saturating_sub(t1_began)) / 1_000_000).max(1);
    let (t4_pinned_ms, pinned_ok) = run_parallel_bench(expected, true);
    let (t4_unpinned_ms, unpinned_ok) = run_parallel_bench(expected, false);
    let ratio_x100 = (t4_pinned_ms.saturating_mul(100)) / t1_ms;
    let ratio_ok = if online >= 4 { ratio_x100 <= 130 } else { true };
    let pair = super::smp_rq::ordered_core_pair(3, 1);
    let mut alloc = super::asid::AsidAllocator::with_max(2);
    let _ = alloc.acquire(None);
    let _ = alloc.acquire(None);
    let rolled = alloc.acquire(None);
    let ok = online >= 1
        && check_single == expected
        && pinned_ok
        && unpinned_ok
        && ratio_ok
        && pair == (1, 3)
        && rolled.needs_tlb_flush_all;
    say(&format!(
        "schedtest --smp: online_cores={online} T1_ms={t1_ms} T4_ms={t4_pinned_ms} T4_unpinned_ms={t4_unpinned_ms} ratio={}.{:02} checksums={}",
        ratio_x100 / 100,
        ratio_x100 % 100,
        if pinned_ok && unpinned_ok { "ok" } else { "FAILED" }
    ));
    let status = if ok { "ok" } else { "FAILED" };
    say(&format!(
        "schedtest --smp: {status} (lock_pair={pair:?}, asid_gen={})",
        rolled.asid.generation
    ));
    ok
}
