//! Physical frame allocator facade.
//!
//! Preserves the existing public API while delegating to the per-frame
//! descriptor array (`page`) and IRQ-safe buddy allocator (`buddy`).

use crate::memory::buddy::{self, Zone};
use crate::memory::kmap::PhysRange;
use crate::memory::page;
use crate::memory::{PhysAddr, PAGE_SIZE};
use crate::println;

/// A physical frame handle — automatically drops its `FrameRef` on Drop.
#[derive(Debug)]
pub struct Frame {
    pub paddr: PhysAddr,
    pub order: usize,
    inner: page::FrameRef,
}

impl Frame {
    /// Create a frame from a physical address (order 0, refcount already 1).
    pub const fn new(paddr: PhysAddr) -> Self {
        Self {
            paddr,
            order: 0,
            inner: page::FrameRef::from_raw(paddr, 0),
        }
    }

    /// Get the kernel virtual address for this frame.
    pub fn kernel_vaddr(&self) -> u64 {
        self.inner.kernel_vaddr()
    }

    /// Current reference count of the underlying descriptor.
    pub fn refcount(&self) -> u32 {
        self.inner.refcount()
    }
}

/// Size of one core's boot stack (matches `linker.ld`).
const CORE_STACK_BYTES: u64 = 4 * 1024 * 1024;

/// Unmapped guard page below each boot stack (matches `linker.ld`).
const CORE_GUARD_BYTES: u64 = PAGE_SIZE;

/// Cores that get a boot stack right after the kernel image.
const STACK_CORES: u64 = 4;

/// Bytes after `__kernel_end` that belong to the boot stacks, not to the
/// frame allocator. Handing these out lets the heap overwrite live stacks.
pub const BOOT_STACK_RESERVE: u64 = (CORE_GUARD_BYTES + CORE_STACK_BYTES) * STACK_CORES;

/// First physical address the frame allocator may hand out: past the kernel
/// image and the boot stacks that the linker places directly after it.
pub fn first_allocatable_phys(kernel_end_phys: u64) -> u64 {
    kernel_end_phys + BOOT_STACK_RESERVE
}

/// Initialize the per-frame descriptor array and buddy allocator.
///
/// # Safety
/// Call once, before any other function of this module.
pub unsafe fn init(ram: &[PhysRange], kernel_end_phys: u64) {
    let first_free = first_allocatable_phys(kernel_end_phys).next_multiple_of(PAGE_SIZE);
    let array_range =
        page::init(ram, first_free).expect("[frame-alloc] failed to place PageDesc array in RAM");
    buddy::init(ram, first_free, array_range);
    let s = buddy::stats();
    println!(
        "[frame-alloc] {} total frames ({} MB RAM)",
        s.total_frames,
        s.total_frames as u64 * PAGE_SIZE / (1024 * 1024)
    );
    println!(
        "[frame-alloc] {} free frames ({} MB available)",
        s.free_frames,
        s.free_frames as u64 * PAGE_SIZE / (1024 * 1024)
    );
}

/// Allocate a single 4 KiB physical frame.
pub fn allocate_frame() -> Option<PhysAddr> {
    if let Some(pa) = buddy::alloc_frames(0, Zone::Normal) {
        return Some(pa);
    }
    if crate::memory::oom::handle(crate::memory::oom::OomSeverity::Soft, 1) {
        if let Some(pa) = buddy::alloc_frames(0, Zone::Normal) {
            return Some(pa);
        }
    }
    if crate::memory::oom::handle(crate::memory::oom::OomSeverity::Hard, 1) {
        return buddy::alloc_frames(0, Zone::Normal);
    }
    None
}

/// Allocate `count` contiguous 4 KiB physical frames.
///
/// Rounds up to the next power-of-two buddy block and immediately returns any
/// trailing unused frames `[count .. 1 << order)` back to the buddy allocator,
/// so callers can free every frame in `[0..count)` individually with
/// [`deallocate_frame`] with zero internal fragmentation or leaks.
pub fn allocate_contiguous(count: usize) -> Option<PhysAddr> {
    if count == 0 {
        return None;
    }
    let order = count.next_power_of_two().trailing_zeros() as usize;
    let start = buddy::alloc_frames(order, Zone::Normal)?;
    let total = 1usize << order;
    for off in count..total {
        buddy::free_frames(PhysAddr::new(start.0 + off as u64 * PAGE_SIZE), 0);
    }
    Some(start)
}

/// Allocate contiguous frames returning a `Vec`.
pub fn allocate_contiguous_frames(count: usize) -> Option<alloc::vec::Vec<PhysAddr>> {
    let start = allocate_contiguous(count)?;
    let mut vec = alloc::vec::Vec::with_capacity(count);
    for i in 0..count {
        vec.push(PhysAddr::new(start.0 + i as u64 * PAGE_SIZE));
    }
    Some(vec)
}

/// Deallocate a single 4 KiB physical frame.
pub fn deallocate_frame(paddr: PhysAddr) {
    buddy::free_frames(paddr, 0);
}

/// Get frame allocator statistics `(total_frames, allocated_frames, first_free_pfn)`.
pub fn stats() -> (usize, usize, usize) {
    let s = buddy::stats();
    (s.total_frames, s.allocated_frames, s.first_free_pfn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_allocatable_skips_all_core_stacks() {
        let kernel_end = 0x3c7000;
        let first = first_allocatable_phys(kernel_end);
        assert_eq!(first, kernel_end + 16 * 1024 * 1024 + 4 * PAGE_SIZE);
    }

    #[test]
    fn heap_of_any_size_below_stack_reserve_never_reaches_core0_stack_top() {
        let kernel_end = 0x3c7000u64;
        let core0_stack_top = kernel_end + CORE_STACK_BYTES;
        assert!(first_allocatable_phys(kernel_end) >= core0_stack_top);
    }
}
