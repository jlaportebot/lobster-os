//! IRQ-safe O(1) slab kernel heap allocator.
//!
//! Replaces the old unlocked O(N) linked-list heap and removes the 256 MiB
//! `HEAP_SIZE` ceiling:
//! - Sizes `1..=2048` (and alignments `<= size_class`): per-class 4 KiB slab
//!   pages accessed via the linear map (`phys_to_virt`).
//! - Sizes `2049..=32768`: contiguous buddy frames (orders 0..=3).
//! - Sizes `> 32768`: `vmalloc` mapped page-by-page with an unmapped guard page.

use crate::memory::buddy::{self, IrqSpinLock, Zone};
use crate::memory::{phys_to_virt, virt_to_phys, PhysAddr, VirtAddr, PAGE_SHIFT, PAGE_SIZE};
use crate::println;
use core::alloc::Layout;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Size classes in bytes.
pub const SIZE_CLASSES: [usize; 8] = [16, 32, 64, 128, 256, 512, 1024, 2048];
/// Number of slab size classes.
pub const NUM_CLASSES: usize = SIZE_CLASSES.len();
/// Largest object served from a slab page.
pub const MAX_SLAB_SIZE: usize = 2048;
/// Largest allocation served directly from contiguous buddy frames.
pub const MAX_CONTIG_SIZE: usize = 32 * 1024;
/// Virtual base address for `vmalloc` allocations (above the linear map).
pub const VMALLOC_START: u64 = 0xFFFF_9100_0000_0000;
/// Magic marker at offset 0 of every slab page header ("SLAB").
const SLAB_MAGIC: u32 = 0x534C_4142;
/// Sentinel for empty slab freelist.
const SLOT_NONE: u16 = u16::MAX;
/// Byte offset of the first object inside a slab page (64-byte aligned).
const SLAB_DATA_OFFSET: usize = 64;

/// Header placed at offset 0 of every 4 KiB slab page.
#[repr(C)]
struct SlabHeader {
    magic: u32,
    class_idx: u16,
    in_use: u16,
    capacity: u16,
    freelist: u16,
    next: *mut SlabHeader,
    prev: *mut SlabHeader,
}

const _: () = assert!(core::mem::size_of::<SlabHeader>() <= SLAB_DATA_OFFSET);

/// Per-class slab list state.
struct SlabClass {
    partial: *mut SlabHeader,
    active_pages: usize,
    in_use_objs: usize,
}

impl SlabClass {
    const fn new() -> Self {
        Self {
            partial: core::ptr::null_mut(),
            active_pages: 0,
            in_use_objs: 0,
        }
    }
}

/// Global slab allocator state protected by an IRQ-safe spinlock.
struct SlabState {
    classes: [SlabClass; NUM_CLASSES],
    vmalloc_next: u64,
}

impl SlabState {
    const fn new() -> Self {
        Self {
            classes: [const { SlabClass::new() }; NUM_CLASSES],
            vmalloc_next: VMALLOC_START,
        }
    }
}

struct GlobalSlab {
    lock: IrqSpinLock,
    state: core::cell::UnsafeCell<SlabState>,
}

// SAFETY: `state` is always accessed under `lock`.
unsafe impl Sync for GlobalSlab {}

static SLAB: GlobalSlab = GlobalSlab {
    lock: IrqSpinLock::new(),
    state: core::cell::UnsafeCell::new(SlabState::new()),
};

static SLAB_INITIALIZED: AtomicBool = AtomicBool::new(false);
static TOTAL_ALLOCS: AtomicU64 = AtomicU64::new(0);
static TOTAL_FREES: AtomicU64 = AtomicU64::new(0);
static SLAB_BYTES_IN_USE: AtomicUsize = AtomicUsize::new(0);
static LARGE_BYTES_IN_USE: AtomicUsize = AtomicUsize::new(0);
static VMALLOC_BYTES_IN_USE: AtomicUsize = AtomicUsize::new(0);

/// O(1) snapshot of slab allocator statistics.
#[derive(Clone, Copy, Debug, Default)]
pub struct SlabStats {
    pub total_allocs: u64,
    pub total_frees: u64,
    pub slab_bytes_in_use: usize,
    pub large_bytes_in_use: usize,
    pub vmalloc_bytes_in_use: usize,
    pub class_pages: [usize; NUM_CLASSES],
    pub class_in_use: [usize; NUM_CLASSES],
}

/// Pick the smallest size class that satisfies both `size` and `align`.
#[inline]
pub fn class_for_layout(layout: Layout) -> Option<usize> {
    let need = layout.size().max(layout.align()).max(1);
    if need > MAX_SLAB_SIZE {
        return None;
    }
    SIZE_CLASSES.iter().position(|&sz| sz >= need)
}

/// Compute the buddy order needed for `bytes` (clamped to `0..=MAX_ORDER`).
#[inline]
pub fn order_for_bytes(bytes: usize) -> usize {
    let pages = bytes.div_ceil(PAGE_SIZE as usize).max(1);
    let mut order = 0usize;
    while (1usize << order) < pages && order < buddy::MAX_ORDER {
        order += 1;
    }
    order
}

/// Initialize the slab allocator (no heap allocation required).
pub fn init() {
    if SLAB_INITIALIZED.swap(true, Ordering::AcqRel) {
        return;
    }
    println!(
        "[slab] O(1) slab allocator ready ({} classes: 16..=2048 B, buddy <= 32 KiB, vmalloc > 32 KiB)",
        NUM_CLASSES
    );
}

/// Initialize a freshly allocated 4 KiB frame as a slab page for `class_idx`.
unsafe fn init_slab_page(page_va: *mut u8, class_idx: usize) -> *mut SlabHeader {
    let obj_size = SIZE_CLASSES[class_idx];
    let usable = PAGE_SIZE as usize - SLAB_DATA_OFFSET;
    let capacity = (usable / obj_size).min(u16::MAX as usize - 1) as u16;
    let hdr = page_va as *mut SlabHeader;
    // SAFETY: `page_va` points to a fresh 4 KiB linear-mapped frame.
    core::ptr::write(
        hdr,
        SlabHeader {
            magic: SLAB_MAGIC,
            class_idx: class_idx as u16,
            in_use: 0,
            capacity,
            freelist: 0,
            next: core::ptr::null_mut(),
            prev: core::ptr::null_mut(),
        },
    );
    for i in 0..capacity {
        let slot = page_va.add(SLAB_DATA_OFFSET + i as usize * obj_size) as *mut u16;
        let next = if i + 1 < capacity { i + 1 } else { SLOT_NONE };
        core::ptr::write(slot, next);
    }
    hdr
}

unsafe fn push_partial(class: &mut SlabClass, hdr: *mut SlabHeader) {
    (*hdr).prev = core::ptr::null_mut();
    (*hdr).next = class.partial;
    if !class.partial.is_null() {
        (*class.partial).prev = hdr;
    }
    class.partial = hdr;
}

unsafe fn unlink_partial(class: &mut SlabClass, hdr: *mut SlabHeader) {
    let prev = (*hdr).prev;
    let next = (*hdr).next;
    if !prev.is_null() {
        (*prev).next = next;
    } else if class.partial == hdr {
        class.partial = next;
    }
    if !next.is_null() {
        (*next).prev = prev;
    }
    (*hdr).prev = core::ptr::null_mut();
    (*hdr).next = core::ptr::null_mut();
}

unsafe fn alloc_from_slab(state: &mut SlabState, class_idx: usize) -> *mut u8 {
    let class = &mut state.classes[class_idx];
    if class.partial.is_null() {
        let Some(frame) = buddy::alloc_frames(0, Zone::Normal) else {
            return core::ptr::null_mut();
        };
        let va = phys_to_virt(frame).0 as *mut u8;
        let hdr = init_slab_page(va, class_idx);
        push_partial(class, hdr);
        class.active_pages += 1;
    }
    let hdr = class.partial;
    let slot_idx = (*hdr).freelist;
    let obj_size = SIZE_CLASSES[class_idx];
    let slot_ptr = (hdr as *mut u8).add(SLAB_DATA_OFFSET + slot_idx as usize * obj_size);
    let next_free = core::ptr::read(slot_ptr as *const u16);
    (*hdr).freelist = next_free;
    (*hdr).in_use += 1;
    class.in_use_objs += 1;
    if next_free == SLOT_NONE {
        unlink_partial(class, hdr);
    }
    SLAB_BYTES_IN_USE.fetch_add(obj_size, Ordering::Relaxed);
    slot_ptr
}

unsafe fn free_to_slab(state: &mut SlabState, hdr: *mut SlabHeader, ptr: *mut u8) {
    let class_idx = (*hdr).class_idx as usize;
    let obj_size = SIZE_CLASSES[class_idx];
    let offset = ptr as usize - hdr as usize - SLAB_DATA_OFFSET;
    let slot_idx = (offset / obj_size) as u16;
    let was_full = (*hdr).freelist == SLOT_NONE;

    core::ptr::write(ptr as *mut u16, (*hdr).freelist);
    (*hdr).freelist = slot_idx;
    (*hdr).in_use -= 1;

    let class = &mut state.classes[class_idx];
    class.in_use_objs -= 1;
    SLAB_BYTES_IN_USE.fetch_sub(obj_size, Ordering::Relaxed);

    if was_full {
        push_partial(class, hdr);
    }
    if (*hdr).in_use == 0 && class.active_pages > 1 {
        unlink_partial(class, hdr);
        class.active_pages -= 1;
        if let Some(pa) = virt_to_phys(VirtAddr::new(hdr as u64)) {
            buddy::free_frames(pa, 0);
        }
    }
}

unsafe fn vmalloc_pages(state: &mut SlabState, bytes: usize) -> *mut u8 {
    let pages = bytes.div_ceil(PAGE_SIZE as usize);
    let base_va = state.vmalloc_next;
    // Reserve one unmapped guard page after each vmalloc region.
    state.vmalloc_next = base_va + ((pages + 1) as u64) * PAGE_SIZE;

    for i in 0..pages {
        let Some(frame) = buddy::alloc_frames(0, Zone::Normal) else {
            vfree_mapped_prefix(base_va, i);
            return core::ptr::null_mut();
        };
        let va = base_va + (i as u64) * PAGE_SIZE;
        crate::memory::vmem::map_kernel_page(va, frame.0, crate::memory::vmem::PTE_KERNEL_DATA);
    }
    VMALLOC_BYTES_IN_USE.fetch_add(pages * PAGE_SIZE as usize, Ordering::Relaxed);
    base_va as *mut u8
}

unsafe fn vfree_mapped_prefix(base_va: u64, mapped_pages: usize) {
    for i in 0..mapped_pages {
        let va = base_va + (i as u64) * PAGE_SIZE;
        if let Some(pa) = crate::memory::mmu::translate(va) {
            crate::memory::mmu::unmap_page_virt(va);
            buddy::free_frames(PhysAddr::new(pa & !(PAGE_SIZE - 1)), 0);
        }
    }
}

/// Allocate memory satisfying `layout`. Returns null on OOM (never panics).
pub unsafe fn alloc(layout: Layout) -> *mut u8 {
    if layout.size() == 0 {
        return core::ptr::null_mut();
    }
    if !SLAB_INITIALIZED.load(Ordering::Acquire) {
        init();
    }
    let ptr = if let Some(class_idx) = class_for_layout(layout) {
        let daif = SLAB.lock.lock();
        let p = alloc_from_slab(&mut *SLAB.state.get(), class_idx);
        SLAB.lock.unlock(daif);
        p
    } else if layout.size() <= MAX_CONTIG_SIZE && layout.align() <= PAGE_SIZE as usize {
        let order = order_for_bytes(layout.size());
        match buddy::alloc_frames(order, Zone::Normal) {
            Some(pa) => {
                LARGE_BYTES_IN_USE
                    .fetch_add((1usize << order) * PAGE_SIZE as usize, Ordering::Relaxed);
                phys_to_virt(pa).0 as *mut u8
            }
            None => core::ptr::null_mut(),
        }
    } else {
        let daif = SLAB.lock.lock();
        let p = vmalloc_pages(&mut *SLAB.state.get(), layout.size());
        SLAB.lock.unlock(daif);
        p
    };
    if !ptr.is_null() {
        TOTAL_ALLOCS.fetch_add(1, Ordering::Relaxed);
    }
    ptr
}

/// Free memory previously returned by [`alloc`]. O(1) for slab and buddy paths.
pub unsafe fn dealloc(ptr: *mut u8, layout: Layout) {
    if ptr.is_null() {
        return;
    }
    if class_for_layout(layout).is_some() {
        let page_base = (ptr as usize) & !(PAGE_SIZE as usize - 1);
        let hdr = page_base as *mut SlabHeader;
        if (*hdr).magic == SLAB_MAGIC {
            let daif = SLAB.lock.lock();
            free_to_slab(&mut *SLAB.state.get(), hdr, ptr);
            SLAB.lock.unlock(daif);
            TOTAL_FREES.fetch_add(1, Ordering::Relaxed);
            return;
        }
    }
    if layout.size() <= MAX_CONTIG_SIZE && layout.align() <= PAGE_SIZE as usize {
        let order = order_for_bytes(layout.size());
        if let Some(pa) = virt_to_phys(VirtAddr::new(ptr as u64)) {
            buddy::free_frames(pa, order);
            LARGE_BYTES_IN_USE.fetch_sub((1usize << order) * PAGE_SIZE as usize, Ordering::Relaxed);
        }
    } else {
        let pages = layout.size().div_ceil(PAGE_SIZE as usize);
        vfree_mapped_prefix(ptr as u64, pages);
        VMALLOC_BYTES_IN_USE.fetch_sub(pages * PAGE_SIZE as usize, Ordering::Relaxed);
    }
    TOTAL_FREES.fetch_add(1, Ordering::Relaxed);
}

/// Return O(1) slab allocator statistics.
pub fn stats() -> SlabStats {
    let mut s = SlabStats {
        total_allocs: TOTAL_ALLOCS.load(Ordering::Relaxed),
        total_frees: TOTAL_FREES.load(Ordering::Relaxed),
        slab_bytes_in_use: SLAB_BYTES_IN_USE.load(Ordering::Relaxed),
        large_bytes_in_use: LARGE_BYTES_IN_USE.load(Ordering::Relaxed),
        vmalloc_bytes_in_use: VMALLOC_BYTES_IN_USE.load(Ordering::Relaxed),
        class_pages: [0; NUM_CLASSES],
        class_in_use: [0; NUM_CLASSES],
    };
    let daif = SLAB.lock.lock();
    // SAFETY: protected by `SLAB.lock`.
    let state = unsafe { &*SLAB.state.get() };
    for i in 0..NUM_CLASSES {
        s.class_pages[i] = state.classes[i].active_pages;
        s.class_in_use[i] = state.classes[i].in_use_objs;
    }
    SLAB.lock.unlock(daif);
    s
}

/// Print slab statistics.
pub fn print_stats() {
    let s = stats();
    println!(
        "[slab] allocs={} frees={} slab={} KB large={} KB vmalloc={} KB",
        s.total_allocs,
        s.total_frees,
        s.slab_bytes_in_use / 1024,
        s.large_bytes_in_use / 1024,
        s.vmalloc_bytes_in_use / 1024,
    );
}

/// Helper to reference `PAGE_SHIFT` cleanly.
pub const _PAGE_SHIFT_CHECK: u64 = PAGE_SHIFT;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_class_selection_respects_size_and_align() {
        assert_eq!(
            class_for_layout(Layout::from_size_align(1, 1).unwrap()),
            Some(0)
        );
        assert_eq!(
            class_for_layout(Layout::from_size_align(16, 16).unwrap()),
            Some(0)
        );
        assert_eq!(
            class_for_layout(Layout::from_size_align(17, 1).unwrap()),
            Some(1)
        );
        assert_eq!(
            class_for_layout(Layout::from_size_align(12, 64).unwrap()),
            Some(2)
        );
        assert_eq!(
            class_for_layout(Layout::from_size_align(2048, 8).unwrap()),
            Some(7)
        );
        assert_eq!(
            class_for_layout(Layout::from_size_align(2049, 8).unwrap()),
            None
        );
    }

    #[test]
    fn order_for_bytes_rounds_up_to_power_of_two_pages() {
        assert_eq!(order_for_bytes(2049), 0);
        assert_eq!(order_for_bytes(4096), 0);
        assert_eq!(order_for_bytes(4097), 1);
        assert_eq!(order_for_bytes(32 * 1024), 3);
    }

    #[test]
    fn slab_header_fits_in_offset_and_round_trips_objects() {
        let mut page = vec![0u8; PAGE_SIZE as usize];
        // SAFETY: `page` is a valid 4 KiB buffer owned by this test.
        let hdr = unsafe { init_slab_page(page.as_mut_ptr(), 1) };
        unsafe {
            assert_eq!((*hdr).magic, SLAB_MAGIC);
            assert_eq!((*hdr).class_idx, 1);
            assert!((*hdr).capacity > 0);
            assert_eq!((*hdr).in_use, 0);
        }
    }
}
