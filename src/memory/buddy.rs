//! IRQ-safe physical frame buddy allocator (orders 0..=10).
//!
//! Replaces the old O(N) linear bitmap scan and its broken `read_volatile`
//! spinlock. Features:
//! - Three zones: LOW (< 1 GiB), DMA32 (< 4 GiB), NORMAL (all RAM).
//! - Intrusive free lists linked through [`PageDesc::next_free`].
//! - Split on allocation, coalesce with buddy on free.
//! - 1% reserve for page-fault and reclaim paths.
//! - Per-core single-frame cache (batch 32).
//! - Double-free and reserved-free guards.

use crate::memory::kmap::PhysRange;
use crate::memory::page::{
    self, PageDesc, DESC_NONE, FLAG_COMPOUND, FLAG_FREE, FLAG_RESERVED, MAX_SECTIONS, ZONE_DMA32,
    ZONE_LOW, ZONE_NORMAL,
};
use crate::memory::{phys_to_virt, PhysAddr, PAGE_SHIFT, PAGE_SIZE};
use crate::println;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Maximum buddy order (2^10 * 4 KiB = 4 MiB).
pub const MAX_ORDER: usize = 10;
/// Number of buddy orders (0..=10).
pub const NUM_ORDERS: usize = MAX_ORDER + 1;
/// Number of zones (LOW, DMA32, NORMAL).
pub const NUM_ZONES: usize = 3;
/// Per-core single-frame cache capacity.
pub const PER_CORE_BATCH: usize = 32;
/// Maximum number of CPU cores with a per-core cache.
const MAX_CORES: usize = 4;

/// Allocation zone ordered by upper physical address bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// Under 1 GiB (mailbox, firmware, legacy DMA).
    Low = 0,
    /// Under 4 GiB (32-bit DMA).
    Dma32 = 1,
    /// Anywhere in RAM (preferred fallback: NORMAL -> DMA32 -> LOW).
    Normal = 2,
}

impl Zone {
    #[cfg(test)]
    fn from_u8(v: u8) -> Self {
        match v {
            ZONE_LOW => Zone::Low,
            ZONE_DMA32 => Zone::Dma32,
            _ => Zone::Normal,
        }
    }

    fn fallback_order(self) -> &'static [usize] {
        match self {
            Zone::Low => &[ZONE_LOW as usize],
            Zone::Dma32 => &[ZONE_DMA32 as usize, ZONE_LOW as usize],
            Zone::Normal => &[ZONE_NORMAL as usize, ZONE_DMA32 as usize, ZONE_LOW as usize],
        }
    }
}

/// Real IRQ-safe spinlock using an `AtomicBool` in static storage.
pub struct IrqSpinLock {
    locked: AtomicBool,
}

impl Default for IrqSpinLock {
    fn default() -> Self {
        Self::new()
    }
}

impl IrqSpinLock {
    pub const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
        }
    }

    /// Acquire the lock with IRQs masked; returns saved DAIF flags.
    #[inline]
    pub fn lock(&self) -> u64 {
        let daif = crate::arch::cpu::irq_save();
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        daif
    }

    /// Release the lock and restore saved DAIF flags.
    #[inline]
    pub fn unlock(&self, daif: u64) {
        self.locked.store(false, Ordering::Release);
        crate::arch::cpu::irq_restore(daif);
    }
}

/// O(1) buddy allocator statistics.
#[derive(Clone, Copy, Debug, Default)]
pub struct BuddyStats {
    pub total_frames: usize,
    pub free_frames: usize,
    pub allocated_frames: usize,
    pub reserve_frames: usize,
    pub first_free_pfn: usize,
    pub zone_free: [usize; NUM_ZONES],
}

/// Core buddy state over `PageDesc` indices.
pub struct BuddyState {
    free_lists: [[u32; NUM_ORDERS]; NUM_ZONES],
    zone_free: [usize; NUM_ZONES],
    total_frames: usize,
    free_frames: usize,
    reserve_frames: usize,
    first_free_pfn: usize,
    initialized: bool,
}

impl Default for BuddyState {
    fn default() -> Self {
        Self::new()
    }
}

impl BuddyState {
    pub const fn new() -> Self {
        Self {
            free_lists: [[DESC_NONE; NUM_ORDERS]; NUM_ZONES],
            zone_free: [0; NUM_ZONES],
            total_frames: 0,
            free_frames: 0,
            reserve_frames: 0,
            first_free_pfn: 0,
            initialized: false,
        }
    }

    /// Push descriptor `idx` onto the head of `(zone, order)` free list.
    fn list_push(&mut self, descs: &[PageDesc], zone: usize, order: usize, idx: u32) {
        let head = self.free_lists[zone][order];
        descs[idx as usize].next_free.store(head, Ordering::Relaxed);
        descs[idx as usize]
            .order
            .store(order as u8, Ordering::Relaxed);
        descs[idx as usize]
            .flags
            .store(FLAG_FREE, Ordering::Release);
        self.free_lists[zone][order] = idx;
    }

    /// Pop the head of `(zone, order)` free list, if any.
    fn list_pop(&mut self, descs: &[PageDesc], zone: usize, order: usize) -> Option<u32> {
        let head = self.free_lists[zone][order];
        if head == DESC_NONE {
            return None;
        }
        let next = descs[head as usize].next_free.load(Ordering::Relaxed);
        self.free_lists[zone][order] = next;
        descs[head as usize]
            .next_free
            .store(DESC_NONE, Ordering::Relaxed);
        descs[head as usize].flags.store(0, Ordering::Release);
        Some(head)
    }

    /// Remove a specific `target` index from `(zone, order)` free list.
    fn list_remove(&mut self, descs: &[PageDesc], zone: usize, order: usize, target: u32) -> bool {
        let mut prev = DESC_NONE;
        let mut cur = self.free_lists[zone][order];
        while cur != DESC_NONE {
            let next = descs[cur as usize].next_free.load(Ordering::Relaxed);
            if cur == target {
                if prev == DESC_NONE {
                    self.free_lists[zone][order] = next;
                } else {
                    descs[prev as usize]
                        .next_free
                        .store(next, Ordering::Relaxed);
                }
                descs[cur as usize]
                    .next_free
                    .store(DESC_NONE, Ordering::Relaxed);
                descs[cur as usize].flags.store(0, Ordering::Release);
                return true;
            }
            prev = cur;
            cur = next;
        }
        false
    }

    /// Add a single free range `[start_pfn, end_pfn)` by greedily inserting
    /// maximal power-of-two aligned buddy blocks.
    fn add_free_range<F>(&mut self, descs: &[PageDesc], mut pfn: u64, end_pfn: u64, pfn_to_idx: &F)
    where
        F: Fn(u64) -> Option<u32>,
    {
        while pfn < end_pfn {
            let mut order = MAX_ORDER;
            while order > 0 {
                let block = 1u64 << order;
                if pfn.is_multiple_of(block) && pfn + block <= end_pfn {
                    break;
                }
                order -= 1;
            }
            if let Some(idx) = pfn_to_idx(pfn) {
                let zone = descs[idx as usize].zone as usize;
                let frames = 1usize << order;
                self.list_push(descs, zone, order, idx);
                self.zone_free[zone] += frames;
                self.free_frames += frames;
            }
            pfn += 1u64 << order;
        }
    }

    /// Allocate a block of `order` from `zone`. Respects the 1% reserve unless
    /// `allow_reserve` is true.
    pub fn alloc_block<F>(
        &mut self,
        descs: &[PageDesc],
        order: usize,
        zone: Zone,
        allow_reserve: bool,
        idx_to_pfn: &F,
        pfn_to_idx: &F2Placeholder,
    ) -> Option<u32>
    where
        F: Fn(u32) -> Option<u64>,
    {
        let _ = pfn_to_idx;
        if order > MAX_ORDER {
            return None;
        }
        let need = 1usize << order;
        let min_left = if allow_reserve {
            0
        } else {
            self.reserve_frames
        };
        if self.free_frames < need + min_left {
            return None;
        }
        for &z in zone.fallback_order() {
            if let Some(idx) = self.alloc_from_zone(descs, z, order, idx_to_pfn) {
                self.free_frames -= need;
                self.zone_free[z] -= need;
                self.mark_allocated(descs, idx, order);
                return Some(idx);
            }
        }
        None
    }

    fn alloc_from_zone<F>(
        &mut self,
        descs: &[PageDesc],
        zone: usize,
        order: usize,
        idx_to_pfn: &F,
    ) -> Option<u32>
    where
        F: Fn(u32) -> Option<u64>,
    {
        let mut cur_order = order;
        while cur_order <= MAX_ORDER {
            if let Some(idx) = self.list_pop(descs, zone, cur_order) {
                self.split_block(descs, zone, idx, cur_order, order, idx_to_pfn);
                return Some(idx);
            }
            cur_order += 1;
        }
        None
    }

    fn split_block<F>(
        &mut self,
        descs: &[PageDesc],
        zone: usize,
        idx: u32,
        mut cur_order: usize,
        target_order: usize,
        idx_to_pfn: &F,
    ) where
        F: Fn(u32) -> Option<u64>,
    {
        let base_pfn = match idx_to_pfn(idx) {
            Some(p) => p,
            None => return,
        };
        let _ = base_pfn;
        while cur_order > target_order {
            cur_order -= 1;
            let buddy_idx = idx + (1u32 << cur_order);
            self.list_push(descs, zone, cur_order, buddy_idx);
        }
    }

    fn mark_allocated(&self, descs: &[PageDesc], idx: u32, order: usize) {
        let head = &descs[idx as usize];
        head.refcount.store(1, Ordering::Release);
        head.order.store(order as u8, Ordering::Relaxed);
        let flags = if order > 0 { FLAG_COMPOUND } else { 0 };
        head.flags.store(flags, Ordering::Release);
    }

    /// Free a block of `order` starting at `idx`, coalescing with free buddies.
    /// Returns `false` if refused (double-free or reserved frame).
    pub fn free_block<F1, F2>(
        &mut self,
        descs: &[PageDesc],
        mut idx: u32,
        mut order: usize,
        idx_to_pfn: &F1,
        pfn_to_idx: &F2,
    ) -> bool
    where
        F1: Fn(u32) -> Option<u64>,
        F2: Fn(u64) -> Option<u32>,
    {
        let flags = descs[idx as usize].load_flags();
        if (flags & FLAG_FREE) != 0 {
            debug_assert!(false, "[buddy] double free of descriptor {idx}");
            return false;
        }
        if (flags & FLAG_RESERVED) != 0 {
            debug_assert!(false, "[buddy] free of reserved descriptor {idx}");
            return false;
        }
        let zone = descs[idx as usize].zone as usize;
        let freed_frames = 1usize << order;
        descs[idx as usize].refcount.store(0, Ordering::Release);
        descs[idx as usize].flags.store(0, Ordering::Release);

        while order < MAX_ORDER {
            let pfn = match idx_to_pfn(idx) {
                Some(p) => p,
                None => break,
            };
            let buddy_pfn = pfn ^ (1u64 << order);
            let buddy_idx = match pfn_to_idx(buddy_pfn) {
                Some(b) => b,
                None => break,
            };
            let b_desc = &descs[buddy_idx as usize];
            if b_desc.zone as usize != zone
                || !b_desc.has_flag(FLAG_FREE)
                || b_desc.order.load(Ordering::Relaxed) as usize != order
            {
                break;
            }
            if !self.list_remove(descs, zone, order, buddy_idx) {
                break;
            }
            idx = idx.min(buddy_idx);
            order += 1;
        }
        self.list_push(descs, zone, order, idx);
        self.zone_free[zone] += freed_frames;
        self.free_frames += freed_frames;
        true
    }

    pub fn stats(&self) -> BuddyStats {
        BuddyStats {
            total_frames: self.total_frames,
            free_frames: self.free_frames,
            allocated_frames: self.total_frames.saturating_sub(self.free_frames),
            reserve_frames: self.reserve_frames,
            first_free_pfn: self.first_free_pfn,
            zone_free: self.zone_free,
        }
    }
}

/// Placeholder unit type to keep `alloc_block` signature tidy without extra trait bounds.
pub struct F2Placeholder;

/// Per-core single-frame cache (batch 32) to avoid global lock contention.
struct CoreCache {
    frames: [u64; PER_CORE_BATCH],
    count: usize,
}

impl CoreCache {
    const fn new() -> Self {
        Self {
            frames: [0; PER_CORE_BATCH],
            count: 0,
        }
    }

    fn pop(&mut self) -> Option<PhysAddr> {
        if self.count == 0 {
            return None;
        }
        self.count -= 1;
        Some(PhysAddr::new(self.frames[self.count]))
    }

    fn push(&mut self, paddr: PhysAddr) -> bool {
        if self.count >= PER_CORE_BATCH {
            return false;
        }
        self.frames[self.count] = paddr.0;
        self.count += 1;
        true
    }
}

/// Global buddy allocator protected by an IRQ-safe spinlock.
struct GlobalBuddy {
    lock: IrqSpinLock,
    state: core::cell::UnsafeCell<BuddyState>,
    caches: [core::cell::UnsafeCell<CoreCache>; MAX_CORES],
}

// SAFETY: access to `state` and `caches` is serialized by `lock`.
unsafe impl Sync for GlobalBuddy {}

static BUDDY: GlobalBuddy = GlobalBuddy {
    lock: IrqSpinLock::new(),
    state: core::cell::UnsafeCell::new(BuddyState::new()),
    caches: [const { core::cell::UnsafeCell::new(CoreCache::new()) }; MAX_CORES],
};

static BUDDY_READY: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static FREE_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Return `true` once the buddy allocator is initialized.
#[inline]
pub fn is_initialized() -> bool {
    BUDDY_READY.load(Ordering::Acquire)
}

fn current_core() -> usize {
    #[cfg(target_arch = "aarch64")]
    {
        (crate::arch::cpu::core_id() as usize) % MAX_CORES
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        0
    }
}

fn global_descs() -> &'static [PageDesc] {
    let total = page::total_descriptors();
    let first = page::desc_by_idx(0).expect("[buddy] page descriptors not initialized");
    // SAFETY: `page::init` initialized `total` contiguous `PageDesc` entries.
    unsafe { core::slice::from_raw_parts(first as *const PageDesc, total) }
}

/// Initialize the buddy allocator from `ram` ranges, skipping everything below
/// `first_free_phys` and the `array_reserved` range holding `PageDesc`s.
///
/// # Safety
/// Call once during single-threaded boot after `page::init`.
pub unsafe fn init(ram: &[PhysRange], first_free_phys: u64, array_reserved: PhysRange) {
    let descs = global_descs();
    let daif = BUDDY.lock.lock();
    let state = &mut *BUDDY.state.get();
    state.first_free_pfn = (first_free_phys.next_multiple_of(PAGE_SIZE) >> PAGE_SHIFT) as usize;
    state.total_frames = descs.len();

    let arr_start = array_reserved.start >> PAGE_SHIFT;
    let arr_end = array_reserved.end >> PAGE_SHIFT;
    let min_pfn = state.first_free_pfn as u64;

    for r in ram {
        let r_start = (r.start >> PAGE_SHIFT).max(min_pfn);
        let r_end = r.end >> PAGE_SHIFT;
        if r_start >= r_end {
            continue;
        }
        if r_end <= arr_start || r_start >= arr_end {
            state.add_free_range(descs, r_start, r_end, &|pfn| {
                page::phys_to_idx(PhysAddr::new(pfn << PAGE_SHIFT))
            });
        } else {
            if r_start < arr_start {
                state.add_free_range(descs, r_start, arr_start, &|pfn| {
                    page::phys_to_idx(PhysAddr::new(pfn << PAGE_SHIFT))
                });
            }
            if arr_end < r_end {
                state.add_free_range(descs, arr_end, r_end, &|pfn| {
                    page::phys_to_idx(PhysAddr::new(pfn << PAGE_SHIFT))
                });
            }
        }
    }
    state.reserve_frames = state.free_frames / 100;
    state.initialized = true;
    let s = state.stats();
    BUDDY.lock.unlock(daif);
    BUDDY_READY.store(true, Ordering::Release);

    println!(
        "[buddy] {} total frames ({} MB RAM), {} free ({} MB), reserve {} frames",
        s.total_frames,
        s.total_frames as u64 * PAGE_SIZE / (1024 * 1024),
        s.free_frames,
        s.free_frames as u64 * PAGE_SIZE / (1024 * 1024),
        s.reserve_frames,
    );
}

/// Allocate `2^order` contiguous 4 KiB frames in `zone`.
pub fn alloc_frames(order: usize, zone: Zone) -> Option<PhysAddr> {
    alloc_frames_inner(order, zone, false)
}

/// Allocate `2^order` contiguous frames, allowed to draw from the 1% reserve.
pub fn alloc_frames_reserved(order: usize, zone: Zone) -> Option<PhysAddr> {
    alloc_frames_inner(order, zone, true)
}

fn alloc_frames_inner(order: usize, zone: Zone, allow_reserve: bool) -> Option<PhysAddr> {
    if !is_initialized() {
        return None;
    }
    let descs = global_descs();
    let daif = BUDDY.lock.lock();
    // SAFETY: protected by `BUDDY.lock`.
    let state = unsafe { &mut *BUDDY.state.get() };
    if order == 0 && zone == Zone::Normal && !allow_reserve {
        // SAFETY: protected by `BUDDY.lock`.
        let cache = unsafe { &mut *BUDDY.caches[current_core()].get() };
        if let Some(pa) = cache.pop() {
            if let Some(desc) = page::desc_for_phys(pa) {
                desc.refcount.store(1, Ordering::Release);
            }
            BUDDY.lock.unlock(daif);
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            return Some(pa);
        }
    }
    let idx = state.alloc_block(
        descs,
        order,
        zone,
        allow_reserve,
        &page::idx_to_phys_pfn,
        &F2Placeholder,
    );
    BUDDY.lock.unlock(daif);
    let pa = idx.and_then(page::idx_to_phys);
    if pa.is_some() {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
    }
    pa
}

/// Allocate and zero `2^order` contiguous 4 KiB frames in `zone`.
pub fn alloc_zeroed(order: usize, zone: Zone) -> Option<PhysAddr> {
    let pa = alloc_frames(order, zone)?;
    let bytes = (1usize << order) * PAGE_SIZE as usize;
    let va = phys_to_virt(pa).0 as *mut u8;
    // SAFETY: we own the freshly allocated linear-mapped frames.
    unsafe { core::ptr::write_bytes(va, 0, bytes) };
    Some(pa)
}

/// Free a block of `2^order` frames back to the buddy allocator.
pub fn free_frames(paddr: PhysAddr, order: usize) {
    if !is_initialized() {
        return;
    }
    let Some(idx) = page::phys_to_idx(paddr) else {
        println!("[buddy] refusing to free out-of-range phys {:#x}", paddr.0);
        return;
    };
    let descs = global_descs();
    let daif = BUDDY.lock.lock();
    if order == 0 {
        let desc = &descs[idx as usize];
        if desc.zone == ZONE_NORMAL && !desc.has_flag(FLAG_FREE) && !desc.has_flag(FLAG_RESERVED) {
            // SAFETY: protected by `BUDDY.lock`.
            let cache = unsafe { &mut *BUDDY.caches[current_core()].get() };
            if cache.push(paddr) {
                desc.refcount.store(0, Ordering::Release);
                BUDDY.lock.unlock(daif);
                FREE_COUNT.fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
    }
    // SAFETY: protected by `BUDDY.lock`.
    let state = unsafe { &mut *BUDDY.state.get() };
    let ok = state.free_block(descs, idx, order, &page::idx_to_phys_pfn, &|pfn| {
        page::phys_to_idx(PhysAddr::new(pfn << PAGE_SHIFT))
    });
    BUDDY.lock.unlock(daif);
    if ok {
        FREE_COUNT.fetch_add(1, Ordering::Relaxed);
    } else {
        println!(
            "[buddy] refused invalid free of phys {:#x} order {order}",
            paddr.0
        );
    }
}

/// Return O(1) buddy allocator statistics.
pub fn stats() -> BuddyStats {
    if !is_initialized() {
        return BuddyStats::default();
    }
    let daif = BUDDY.lock.lock();
    // SAFETY: protected by `BUDDY.lock`.
    let mut s = unsafe { (*BUDDY.state.get()).stats() };
    for cache in &BUDDY.caches {
        // SAFETY: protected by `BUDDY.lock`.
        let c = unsafe { &*cache.get() };
        s.free_frames += c.count;
        s.allocated_frames = s.allocated_frames.saturating_sub(c.count);
        s.zone_free[ZONE_NORMAL as usize] += c.count;
    }
    BUDDY.lock.unlock(daif);
    s
}

/// Helper to keep `MAX_SECTIONS` referenced for future per-section locking.
pub const _SECTIONS_BOUND: usize = MAX_SECTIONS;

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicI32, AtomicU16, AtomicU32, AtomicU8};

    fn make_descs(count: usize, base_pfn: u64) -> Vec<PageDesc> {
        (0..count)
            .map(|i| PageDesc {
                refcount: AtomicU32::new(0),
                mapcount: AtomicI32::new(0),
                flags: AtomicU16::new(FLAG_RESERVED),
                order: AtomicU8::new(0),
                zone: page::zone_for_phys((base_pfn + i as u64) << PAGE_SHIFT),
                next_free: AtomicU32::new(DESC_NONE),
            })
            .collect()
    }

    #[test]
    fn alloc_and_free_coalesce_back_to_initial_state() {
        let base_pfn = 0x1000u64;
        let count = 1024usize;
        let descs = make_descs(count, base_pfn);
        let idx_to_pfn = |idx: u32| Some(base_pfn + idx as u64);
        let pfn_to_idx = |pfn: u64| {
            let off = pfn.checked_sub(base_pfn)?;
            (off < count as u64).then_some(off as u32)
        };
        let mut buddy = BuddyState::new();
        buddy.total_frames = count;
        buddy.add_free_range(&descs, base_pfn, base_pfn + count as u64, &pfn_to_idx);
        let initial_free = buddy.free_frames;

        let mut live = Vec::new();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next_rand = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for _ in 0..2000 {
            if next_rand() % 2 == 0 || live.is_empty() {
                let order = (next_rand() % 5) as usize;
                if let Some(idx) = buddy.alloc_block(
                    &descs,
                    order,
                    Zone::Normal,
                    false,
                    &idx_to_pfn,
                    &F2Placeholder,
                ) {
                    live.push((idx, order));
                }
            } else {
                let pos = (next_rand() as usize) % live.len();
                let (idx, order) = live.swap_remove(pos);
                assert!(buddy.free_block(&descs, idx, order, &idx_to_pfn, &pfn_to_idx));
            }
        }
        for (idx, order) in live {
            assert!(buddy.free_block(&descs, idx, order, &idx_to_pfn, &pfn_to_idx));
        }
        assert_eq!(buddy.free_frames, initial_free);
    }

    #[test]
    fn exhaustion_respects_one_percent_reserve() {
        let base_pfn = 0x100u64;
        let count = 200usize;
        let descs = make_descs(count, base_pfn);
        let idx_to_pfn = |idx: u32| Some(base_pfn + idx as u64);
        let pfn_to_idx = |pfn: u64| {
            let off = pfn.checked_sub(base_pfn)?;
            (off < count as u64).then_some(off as u32)
        };
        let mut buddy = BuddyState::new();
        buddy.total_frames = count;
        buddy.add_free_range(&descs, base_pfn, base_pfn + count as u64, &pfn_to_idx);
        buddy.reserve_frames = 2;

        let mut got = 0;
        while buddy
            .alloc_block(&descs, 0, Zone::Normal, false, &idx_to_pfn, &F2Placeholder)
            .is_some()
        {
            got += 1;
        }
        assert_eq!(got, 198);
        assert!(buddy
            .alloc_block(&descs, 0, Zone::Normal, true, &idx_to_pfn, &F2Placeholder)
            .is_some());
    }

    #[test]
    fn odd_holes_and_double_free_guard() {
        let base_pfn = 0x3u64;
        let count = 64usize;
        let descs = make_descs(count, base_pfn);
        let idx_to_pfn = |idx: u32| Some(base_pfn + idx as u64);
        let pfn_to_idx = |pfn: u64| {
            let off = pfn.checked_sub(base_pfn)?;
            (off < count as u64).then_some(off as u32)
        };
        let mut buddy = BuddyState::new();
        buddy.total_frames = count;
        buddy.add_free_range(&descs, base_pfn, base_pfn + 17, &pfn_to_idx);
        buddy.add_free_range(&descs, base_pfn + 23, base_pfn + 50, &pfn_to_idx);
        assert_eq!(buddy.free_frames, 44);
        let idx = buddy
            .alloc_block(&descs, 0, Zone::Normal, false, &idx_to_pfn, &F2Placeholder)
            .unwrap();
        assert!(buddy.free_block(&descs, idx, 0, &idx_to_pfn, &pfn_to_idx));
        #[cfg(not(debug_assertions))]
        assert!(!buddy.free_block(&descs, idx, 0, &idx_to_pfn, &pfn_to_idx));
    }
}
