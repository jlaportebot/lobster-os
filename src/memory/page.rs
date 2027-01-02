//! Per-frame physical page descriptors (`PageDesc`) and owned [`FrameRef`].
//!
//! At boot, [`init`] places one 16-byte descriptor per usable physical RAM
//! frame inside a contiguous range carved out of `ramlist.rs` free memory.
//! Discontiguous RAM ranges (holes) are tracked in a small section table so
//! holes consume zero descriptor memory.

use crate::memory::kmap::PhysRange;
use crate::memory::{phys_to_virt, PhysAddr, PAGE_SHIFT, PAGE_SIZE};
use core::sync::atomic::{
    AtomicI32, AtomicU16, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering,
};

/// Maximum number of discontiguous RAM sections tracked.
pub const MAX_SECTIONS: usize = 32;

/// Sentinel for "no next descriptor index" in intrusive lists.
pub const DESC_NONE: u32 = u32::MAX;

/// Page flag: frame is the head of a free buddy block.
pub const FLAG_FREE: u16 = 1 << 0;
/// Page flag: frame is reserved (kernel image, boot stacks, page array, holes).
pub const FLAG_RESERVED: u16 = 1 << 1;
/// Page flag: frame is managed as a slab page.
pub const FLAG_SLAB: u16 = 1 << 2;
/// Page flag: frame is mapped via `vmalloc`.
pub const FLAG_VMALLOC: u16 = 1 << 3;
/// Page flag: frame is part of a compound multi-frame allocation.
pub const FLAG_COMPOUND: u16 = 1 << 4;
/// Page flag: frame is cached in a per-core `CoreCache`.
pub const FLAG_CACHED: u16 = 1 << 5;

/// Zone identifier stored in [`PageDesc::zone`].
pub const ZONE_LOW: u8 = 0;
/// Zone identifier for DMA32 (< 4 GiB).
pub const ZONE_DMA32: u8 = 1;
/// Zone identifier for normal RAM (>= 4 GiB or fallback).
pub const ZONE_NORMAL: u8 = 2;

/// Physical address boundary of ZONE_LOW (1 GiB).
pub const ZONE_LOW_LIMIT: u64 = 1 << 30;
/// Physical address boundary of ZONE_DMA32 (4 GiB).
pub const ZONE_DMA32_LIMIT: u64 = 4 << 30;

/// Metadata for a single 4 KiB physical RAM frame (16 bytes).
#[repr(C)]
pub struct PageDesc {
    /// Ownership reference count (0 when free or reserved).
    pub refcount: AtomicU32,
    /// Number of user/kernel page-table entries mapping this frame.
    pub mapcount: AtomicI32,
    /// State flags (`FLAG_*`).
    pub flags: AtomicU16,
    /// Buddy block order (0..=10) when free or compound head.
    pub order: AtomicU8,
    /// Physical zone (`ZONE_LOW`, `ZONE_DMA32`, `ZONE_NORMAL`).
    pub zone: u8,
    /// Intrusive free-list link (descriptor index, or [`DESC_NONE`]).
    pub next_free: AtomicU32,
}

const _: () = assert!(core::mem::size_of::<PageDesc>() <= 16);

impl PageDesc {
    /// Read flags atomically.
    #[inline]
    pub fn load_flags(&self) -> u16 {
        self.flags.load(Ordering::Acquire)
    }

    /// Check whether a flag bit is set.
    #[inline]
    pub fn has_flag(&self, flag: u16) -> bool {
        (self.load_flags() & flag) != 0
    }

    /// Set a flag bit atomically.
    #[inline]
    pub fn set_flag(&self, flag: u16) {
        self.flags.fetch_or(flag, Ordering::Release);
    }

    /// Clear a flag bit atomically.
    #[inline]
    pub fn clear_flag(&self, flag: u16) {
        self.flags.fetch_and(!flag, Ordering::Release);
    }

    /// Return the current refcount.
    #[inline]
    pub fn refs(&self) -> u32 {
        self.refcount.load(Ordering::Acquire)
    }
}

/// Physical zone for a physical address.
#[inline]
pub const fn zone_for_phys(pa: u64) -> u8 {
    if pa < ZONE_LOW_LIMIT {
        ZONE_LOW
    } else if pa < ZONE_DMA32_LIMIT {
        ZONE_DMA32
    } else {
        ZONE_NORMAL
    }
}

/// One contiguous physical range covered by a slice of the global descriptor array.
#[derive(Clone, Copy)]
pub struct MemSection {
    /// First physical frame number in this section.
    pub start_pfn: u64,
    /// Number of 4 KiB frames in this section.
    pub len: u32,
    /// Starting index in the global `PageDesc` array.
    pub base_idx: u32,
}

impl MemSection {
    /// Convert a physical frame number to a global descriptor index, if in range.
    #[inline]
    pub fn pfn_to_idx(&self, pfn: u64) -> Option<u32> {
        let offset = pfn.checked_sub(self.start_pfn)?;
        if offset < self.len as u64 {
            Some(self.base_idx + offset as u32)
        } else {
            None
        }
    }

    /// Convert a global descriptor index back to a physical frame number.
    #[inline]
    pub fn idx_to_pfn(&self, idx: u32) -> Option<u64> {
        let offset = idx.checked_sub(self.base_idx)?;
        if offset < self.len {
            Some(self.start_pfn + offset as u64)
        } else {
            None
        }
    }
}

/// Global descriptor table metadata (lock-free after single-threaded [`init`]).
struct GlobalPageTable {
    sections: [AtomicU64; MAX_SECTIONS * 2],
    section_count: AtomicUsize,
    base_virt: AtomicU64,
    total_descs: AtomicUsize,
}

const fn empty_sections() -> [AtomicU64; MAX_SECTIONS * 2] {
    [const { AtomicU64::new(0) }; MAX_SECTIONS * 2]
}

static PAGE_TABLE: GlobalPageTable = GlobalPageTable {
    sections: empty_sections(),
    section_count: AtomicUsize::new(0),
    base_virt: AtomicU64::new(0),
    total_descs: AtomicUsize::new(0),
};

fn store_section(slot: usize, sec: MemSection) {
    let meta = (sec.len as u64) | ((sec.base_idx as u64) << 32);
    PAGE_TABLE.sections[slot * 2].store(sec.start_pfn, Ordering::Release);
    PAGE_TABLE.sections[slot * 2 + 1].store(meta, Ordering::Release);
}

fn load_section(slot: usize) -> MemSection {
    let start_pfn = PAGE_TABLE.sections[slot * 2].load(Ordering::Acquire);
    let meta = PAGE_TABLE.sections[slot * 2 + 1].load(Ordering::Acquire);
    MemSection {
        start_pfn,
        len: meta as u32,
        base_idx: (meta >> 32) as u32,
    }
}

/// Total number of frame descriptors allocated.
#[inline]
pub fn total_descriptors() -> usize {
    PAGE_TABLE.total_descs.load(Ordering::Acquire)
}

/// Find the descriptor index for a physical address.
pub fn phys_to_idx(paddr: PhysAddr) -> Option<u32> {
    let pfn = paddr.0 >> PAGE_SHIFT;
    let count = PAGE_TABLE.section_count.load(Ordering::Acquire);
    for i in 0..count {
        if let Some(idx) = load_section(i).pfn_to_idx(pfn) {
            return Some(idx);
        }
    }
    None
}

/// Convert a global descriptor index back to its physical address.
pub fn idx_to_phys(idx: u32) -> Option<PhysAddr> {
    let count = PAGE_TABLE.section_count.load(Ordering::Acquire);
    for i in 0..count {
        if let Some(pfn) = load_section(i).idx_to_pfn(idx) {
            return Some(PhysAddr::new(pfn << PAGE_SHIFT));
        }
    }
    None
}

/// Convert a global descriptor index back to its physical frame number.
pub fn idx_to_phys_pfn(idx: u32) -> Option<u64> {
    let count = PAGE_TABLE.section_count.load(Ordering::Acquire);
    for i in 0..count {
        if let Some(pfn) = load_section(i).idx_to_pfn(idx) {
            return Some(pfn);
        }
    }
    None
}

/// Borrow the [`PageDesc`] for a global descriptor index.
#[inline]
pub fn desc_by_idx(idx: u32) -> Option<&'static PageDesc> {
    let total = PAGE_TABLE.total_descs.load(Ordering::Acquire);
    if (idx as usize) >= total {
        return None;
    }
    let base = PAGE_TABLE.base_virt.load(Ordering::Acquire) as *const PageDesc;
    if base.is_null() {
        return None;
    }
    // SAFETY: `idx < total` and the descriptor array lives for the entire
    // kernel lifetime after `init`.
    Some(unsafe { &*base.add(idx as usize) })
}

/// Borrow the [`PageDesc`] for a physical address.
#[inline]
pub fn desc_for_phys(paddr: PhysAddr) -> Option<&'static PageDesc> {
    let idx = phys_to_idx(paddr)?;
    desc_by_idx(idx)
}

/// Compute the byte size needed for the descriptor array covering `ram`.
pub fn required_bytes(ram: &[PhysRange]) -> (usize, usize) {
    let mut frames = 0usize;
    for r in ram {
        let start_pfn = r.start.div_ceil(PAGE_SIZE);
        let end_pfn = r.end >> PAGE_SHIFT;
        if end_pfn > start_pfn {
            frames += (end_pfn - start_pfn) as usize;
        }
    }
    let bytes = frames * core::mem::size_of::<PageDesc>();
    (frames, bytes.next_multiple_of(PAGE_SIZE as usize))
}

/// Find a contiguous physical range in `ram` starting at or above `min_phys`
/// that can hold `bytes` of descriptors.
pub fn find_array_region(ram: &[PhysRange], min_phys: u64, bytes: usize) -> Option<PhysRange> {
    let need = bytes as u64;
    for r in ram {
        let start = r.start.max(min_phys).next_multiple_of(PAGE_SIZE);
        if start.checked_add(need).is_some_and(|end| end <= r.end) {
            return Some(PhysRange {
                start,
                end: start + need,
            });
        }
    }
    None
}

/// Initialize the global descriptor table in RAM.
///
/// Returns the physical range occupied by the descriptor array so the buddy
/// allocator can keep it marked reserved.
unsafe fn register_ram_sections(ram: &[PhysRange], array_virt: *mut PageDesc) -> Option<usize> {
    let mut base_idx = 0u32;
    let mut sec_idx = 0usize;
    for r in ram {
        let start_pfn = r.start.div_ceil(PAGE_SIZE);
        let end_pfn = r.end >> PAGE_SHIFT;
        if end_pfn <= start_pfn {
            continue;
        }
        let len = u32::try_from(end_pfn - start_pfn).ok()?;
        store_section(
            sec_idx,
            MemSection {
                start_pfn,
                len,
                base_idx,
            },
        );
        // SAFETY: `array_virt` covers all descriptors inside `array_range`.
        unsafe { init_section_descs(array_virt, start_pfn, base_idx, len) };
        base_idx += len;
        sec_idx += 1;
    }
    Some(sec_idx)
}

///
/// # Safety
/// Call once during single-threaded boot after the linear map is active.
pub unsafe fn init(ram: &[PhysRange], min_phys: u64) -> Option<PhysRange> {
    let (total_frames, bytes) = required_bytes(ram);
    if total_frames == 0 || ram.len() > MAX_SECTIONS {
        return None;
    }
    let array_range = find_array_region(ram, min_phys, bytes)?;
    let array_virt = phys_to_virt(PhysAddr::new(array_range.start)).0 as *mut PageDesc;
    // SAFETY: `array_virt` covers `total_frames` descriptors inside `array_range`.
    let sec_idx = unsafe { register_ram_sections(ram, array_virt)? };
    PAGE_TABLE
        .base_virt
        .store(array_virt as u64, Ordering::Release);
    PAGE_TABLE
        .total_descs
        .store(total_frames, Ordering::Release);
    PAGE_TABLE.section_count.store(sec_idx, Ordering::Release);
    Some(array_range)
}

unsafe fn init_section_descs(base: *mut PageDesc, start_pfn: u64, base_idx: u32, len: u32) {
    for i in 0..len {
        let paddr = (start_pfn + i as u64) << PAGE_SHIFT;
        // SAFETY: caller guarantees `base` has room for `base_idx + len` entries.
        let ptr = unsafe { base.add((base_idx + i) as usize) };
        // SAFETY: `ptr` is valid, properly aligned, and exclusively owned during boot init.
        unsafe {
            core::ptr::write(
                ptr,
                PageDesc {
                    refcount: AtomicU32::new(0),
                    mapcount: AtomicI32::new(0),
                    flags: AtomicU16::new(FLAG_RESERVED),
                    order: AtomicU8::new(0),
                    zone: zone_for_phys(paddr),
                    next_free: AtomicU32::new(DESC_NONE),
                },
            );
        }
    }
}

/// Owned reference-counted handle to a physical frame (or power-of-two block).
#[derive(Debug)]
pub struct FrameRef {
    paddr: PhysAddr,
    order: u8,
}

impl FrameRef {
    /// Wrap a freshly allocated frame block whose refcount is already 1.
    pub const fn from_raw(paddr: PhysAddr, order: u8) -> Self {
        Self { paddr, order }
    }

    /// Physical address of the first frame.
    #[inline]
    pub const fn paddr(&self) -> PhysAddr {
        self.paddr
    }

    /// Buddy order of this block.
    #[inline]
    pub const fn order(&self) -> u8 {
        self.order
    }

    /// Kernel linear-map virtual address for the first frame.
    #[inline]
    pub const fn kernel_vaddr(&self) -> u64 {
        phys_to_virt(self.paddr).0
    }

    /// Current reference count of the underlying descriptor.
    pub fn refcount(&self) -> u32 {
        desc_for_phys(self.paddr).map_or(0, PageDesc::refs)
    }
}

impl Clone for FrameRef {
    fn clone(&self) -> Self {
        if let Some(desc) = desc_for_phys(self.paddr) {
            let prev = desc.refcount.fetch_add(1, Ordering::Relaxed);
            debug_assert!(prev < u32::MAX, "[page] FrameRef refcount overflow");
        }
        Self {
            paddr: self.paddr,
            order: self.order,
        }
    }
}

impl Drop for FrameRef {
    fn drop(&mut self) {
        if cow_deref(self.paddr.0) {
            crate::memory::buddy::free_frames(self.paddr, self.order as usize);
        }
    }
}

/// Decrement the refcount for `paddr` and free the order-0 frame if it drops to 0.
pub fn put_frame(paddr: PhysAddr) -> bool {
    if cow_deref(paddr.0) {
        crate::memory::buddy::free_frames(paddr, 0);
        true
    } else {
        false
    }
}

/// Increment the copy-on-write refcount for the frame at `paddr`.
pub fn cow_ref(paddr: u64) {
    if let Some(desc) = desc_for_phys(PhysAddr::new(paddr)) {
        let prev = desc.refcount.fetch_add(1, Ordering::Relaxed);
        debug_assert!(prev < u32::MAX, "[page] cow_ref refcount overflow");
    }
}

/// Atomically decrement the refcount for `paddr` without underflowing `0`.
/// Returns `true` if this call dropped the count from `1 -> 0` (caller owns free).
pub fn cow_deref(paddr: u64) -> bool {
    let Some(desc) = desc_for_phys(PhysAddr::new(paddr)) else {
        return false;
    };
    let res = desc
        .refcount
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
            if cur == 0 {
                None
            } else {
                Some(cur - 1)
            }
        });
    matches!(res, Ok(1))
}

/// Return `true` when more than one owner references `paddr`.
pub fn cow_is_shared(paddr: u64) -> bool {
    desc_for_phys(PhysAddr::new(paddr)).is_some_and(|d| d.refs() > 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_desc_fits_in_16_bytes() {
        assert!(core::mem::size_of::<PageDesc>() <= 16);
    }

    #[test]
    fn zone_boundaries_match_spec() {
        assert_eq!(zone_for_phys(0), ZONE_LOW);
        assert_eq!(zone_for_phys(ZONE_LOW_LIMIT - PAGE_SIZE), ZONE_LOW);
        assert_eq!(zone_for_phys(ZONE_LOW_LIMIT), ZONE_DMA32);
        assert_eq!(zone_for_phys(ZONE_DMA32_LIMIT - PAGE_SIZE), ZONE_DMA32);
        assert_eq!(zone_for_phys(ZONE_DMA32_LIMIT), ZONE_NORMAL);
    }

    #[test]
    fn mem_section_round_trips_pfn_and_index() {
        let sec = MemSection {
            start_pfn: 0x100,
            len: 16,
            base_idx: 40,
        };
        assert_eq!(sec.pfn_to_idx(0xFF), None);
        assert_eq!(sec.pfn_to_idx(0x100), Some(40));
        assert_eq!(sec.pfn_to_idx(0x10F), Some(55));
        assert_eq!(sec.pfn_to_idx(0x110), None);
        assert_eq!(sec.idx_to_pfn(40), Some(0x100));
        assert_eq!(sec.idx_to_pfn(55), Some(0x10F));
        assert_eq!(sec.idx_to_pfn(56), None);
    }

    #[test]
    fn find_array_region_skips_too_small_first_range() {
        let ram = [
            PhysRange {
                start: 0x8_0000,
                end: 0x9_0000,
            },
            PhysRange {
                start: 0x20_0000,
                end: 0x40_0000,
            },
        ];
        let region = find_array_region(&ram, 0x8_8000, 0x1_0000).unwrap();
        assert_eq!(region.start, 0x20_0000);
        assert_eq!(region.end, 0x21_0000);
    }

    #[test]
    fn required_bytes_aligns_unaligned_start_up() {
        let ram = [PhysRange {
            start: 0x8_0100,
            end: 0x9_0000,
        }];
        let (frames, bytes) = required_bytes(&ram);
        assert_eq!(frames, 15);
        assert_eq!(bytes, PAGE_SIZE as usize);
    }

    #[test]
    fn cow_deref_cas_does_not_underflow_zero() {
        let desc = PageDesc {
            refcount: AtomicU32::new(1),
            mapcount: AtomicI32::new(0),
            flags: AtomicU16::new(0),
            order: AtomicU8::new(0),
            zone: ZONE_LOW,
            next_free: AtomicU32::new(DESC_NONE),
        };
        let res = desc
            .refcount
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                if cur == 0 {
                    None
                } else {
                    Some(cur - 1)
                }
            });
        assert_eq!(res, Ok(1));
        assert_eq!(desc.refs(), 0);
        let res2 = desc
            .refcount
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                if cur == 0 {
                    None
                } else {
                    Some(cur - 1)
                }
            });
        assert_eq!(res2, Err(0));
        assert_eq!(desc.refs(), 0);
    }
}
