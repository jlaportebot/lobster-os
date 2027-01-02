//! Kernel heap allocator facade.
//!
//! Delegates to the IRQ-safe O(1) slab allocator in [`crate::memory::slab`].

use crate::memory::slab;
use core::alloc::{GlobalAlloc, Layout};

/// Initialize the kernel heap (slab allocator).
///
/// # Safety
/// Call once during boot after `frame_alloc::init`.
pub unsafe fn init() {
    slab::init();
}

/// Allocate memory satisfying `layout`. Returns null on OOM.
///
/// # Safety
/// Caller must honor `layout` and free with [`heap_free`].
pub unsafe fn heap_alloc(layout: Layout) -> *mut u8 {
    slab::alloc(layout)
}

/// Free memory previously returned by [`heap_alloc`].
///
/// # Safety
/// `ptr` must have been returned by [`heap_alloc`] with the same `layout`.
pub unsafe fn heap_free(ptr: *mut u8, layout: Layout) {
    slab::dealloc(ptr, layout);
}

/// The global allocator struct.
pub struct LobsterAllocator;

unsafe impl GlobalAlloc for LobsterAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        heap_alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        heap_free(ptr, layout);
    }
}

/// Register the global allocator (bare-metal builds only — host `std` test
/// builds use the system allocator).
#[cfg(not(feature = "std"))]
#[global_allocator]
static ALLOCATOR: LobsterAllocator = LobsterAllocator;

/// Print heap statistics.
pub fn print_stats() {
    slab::print_stats();
}
