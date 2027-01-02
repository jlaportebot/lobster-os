//! Kernel stacks of threads (ADR 0003 step K2): 32 KiB each in a window above
//! the heap, with an unmapped guard page below. Also what the exception vectors
//! and the fatal report know about the stack a core is running on.

use core::ops::Range;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};

use crate::memory::{frame_alloc, vmem, HEAP_START, PAGE_SIZE};
use crate::smp::CORE_COUNT;

/// Usable bytes of a thread's kernel stack.
pub const STACK_BYTES: u64 = 32 * 1024;
/// One slot of the window: the guard page, then the stack.
const SLOT_BYTES: u64 = PAGE_SIZE + STACK_BYTES;
/// Offset above `HEAP_START` where the thread-stack window begins (256 MiB).
const KSTACK_WINDOW_OFFSET: u64 = 0x1000_0000;
/// Where the window starts.
const WINDOW_START: u64 = HEAP_START + KSTACK_WINDOW_OFFSET;
/// Slots in the window, and so threads at most.
pub const MAX_THREADS: usize = 1024;
/// What an IRQ from EL1 must find free below SP (boot.S `IRQ_HEADROOM_BYTES`).
const IRQ_HEADROOM_BYTES: u64 = 8192;
/// Bytes of a thread name that the fatal report can show.
pub const NAME_BYTES: usize = 16;

/// The guard page of window slot `slot`.
#[must_use]
pub const fn guard_of(slot: usize) -> u64 {
    WINDOW_START + slot as u64 * SLOT_BYTES
}

/// The usable stack of window slot `slot`.
#[must_use]
pub const fn usable(slot: usize) -> Range<u64> {
    let bottom = guard_of(slot) + PAGE_SIZE;
    bottom..bottom + STACK_BYTES
}

/// A mapped stack. Dropping it unmaps the pages and frees their frames, so it
/// must not be the stack the caller runs on.
pub struct KStack {
    slot: usize,
}

impl KStack {
    /// Map the stack of window slot `slot`, which must be free.
    pub fn map(slot: usize) -> Option<Self> {
        let stack = Self { slot };
        for va in usable(slot).step_by(PAGE_SIZE as usize) {
            // Dropping `stack` frees what was mapped before a failure.
            let frame = frame_alloc::allocate_frame()?;
            // SAFETY: the address lies in the stack window, which nothing else
            // maps, and the frame is newly allocated.
            unsafe { vmem::map_kernel_page(va, frame.0, vmem::PTE_KERNEL_DATA) };
        }
        Some(stack)
    }

    /// The usable addresses.
    #[must_use]
    pub const fn range(&self) -> Range<u64> {
        usable(self.slot)
    }
}

impl Drop for KStack {
    fn drop(&mut self) {
        for va in usable(self.slot).step_by(PAGE_SIZE as usize) {
            let Some(frame) = vmem::translate_va(crate::memory::VirtAddr::new(va)) else {
                continue;
            };
            // SAFETY: the page was mapped by `map` and no thread uses this
            // stack any more. Unmapping invalidates the TLB entry on all cores
            // before the frame is given back.
            unsafe { vmem::unmap_kernel_page(va) };
            frame_alloc::deallocate_frame(frame);
        }
    }
}

extern "C" {
    /// Per core `[lowest SP an IRQ may find, span above it]` (boot.S).
    static __kstack_limits: [[AtomicU64; 2]; CORE_COUNT];
}

/// The thread on each core, for the fatal report, which takes no lock.
struct Running {
    number: AtomicU32,
    name: [AtomicU8; NAME_BYTES],
}

static RUNNING: [Running; CORE_COUNT] = [const {
    Running {
        number: AtomicU32::new(0),
        name: [const { AtomicU8::new(0) }; NAME_BYTES],
    }
}; CORE_COUNT];

fn this_core() -> usize {
    crate::smp::current_core_id() as usize % CORE_COUNT
}

/// The stack `core` is running on.
#[must_use]
pub fn stack_of_core(core: usize) -> Range<u64> {
    // SAFETY: the table is defined in boot.S and only read and written
    // atomically after each core has filled its own entry.
    let [low, span] = unsafe { &__kstack_limits[core] };
    let low = low.load(Ordering::Relaxed);
    low - IRQ_HEADROOM_BYTES..low + span.load(Ordering::Relaxed)
}

/// Record that this core is about to run on `stack` as the thread `number`
/// called `name`. Call with IRQs masked, before SP moves.
pub fn publish(number: u32, name: &[u8; NAME_BYTES], stack: Range<u64>) {
    let core = this_core();
    let low = stack.start + IRQ_HEADROOM_BYTES;
    // SAFETY: as in `stack_of_core`; this core's vectors cannot read the two
    // words in between, because IRQs are masked.
    let limits = unsafe { &__kstack_limits[core] };
    limits[0].store(low, Ordering::Relaxed);
    limits[1].store(stack.end - low, Ordering::Relaxed);
    RUNNING[core].number.store(number, Ordering::Relaxed);
    for (cell, &byte) in RUNNING[core].name.iter().zip(name) {
        cell.store(byte, Ordering::Relaxed);
    }
}

/// The number and name of the thread on `core`; an empty name before the first
/// switch.
#[must_use]
pub fn running(core: usize) -> (u32, [u8; NAME_BYTES]) {
    let running = &RUNNING[core];
    let name = core::array::from_fn(|i| running.name[i].load(Ordering::Relaxed));
    (running.number.load(Ordering::Relaxed), name)
}
