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
    self, PageDesc, DESC_NONE, FLAG_CACHED, FLAG_COMPOUND, FLAG_FREE, FLAG_RESERVED, ZONE_DMA32,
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
                // Clear FLAG_RESERVED on every frame in the range, not just the head.
                for off in 0..frames {
                    let d = &descs[idx as usize + off];
                    d.refcount.store(0, Ordering::Relaxed);
                    d.order.store(0, Ordering::Relaxed);
                    d.flags.store(0, Ordering::Release);
                }
                self.list_push(descs, zone, order, idx);
                self.zone_free[zone] += frames;
                self.free_frames += frames;
            }
            pfn += 1u64 << order;
        }
    }

    /// Allocate a block of `order` from `zone`. Respects the 1% reserve unless
    /// `allow_reserve` is true.
    pub fn alloc_block(
        &mut self,
        descs: &[PageDesc],
        order: usize,
        zone: Zone,
        allow_reserve: bool,
    ) -> Option<u32> {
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
            if let Some(idx) = self.alloc_from_zone(descs, z, order) {
                self.free_frames -= need;
                self.zone_free[z] -= need;
                self.mark_allocated(descs, idx, order);
                return Some(idx);
            }
        }
        None
    }

    fn alloc_from_zone(&mut self, descs: &[PageDesc], zone: usize, order: usize) -> Option<u32> {
        let mut cur_order = order;
        while cur_order <= MAX_ORDER {
            if let Some(idx) = self.list_pop(descs, zone, cur_order) {
                self.split_block(descs, zone, idx, cur_order, order);
                return Some(idx);
            }
            cur_order += 1;
        }
        None
    }

    fn split_block(
        &mut self,
        descs: &[PageDesc],
        zone: usize,
        idx: u32,
        mut cur_order: usize,
        target_order: usize,
    ) {
        while cur_order > target_order {
            cur_order -= 1;
            let buddy_idx = idx + (1u32 << cur_order);
            self.list_push(descs, zone, cur_order, buddy_idx);
        }
    }

    fn mark_allocated(&self, descs: &[PageDesc], idx: u32, order: usize) {
        let frames = 1usize << order;
        for off in 1..frames {
            let tail = &descs[idx as usize + off];
            tail.refcount.store(1, Ordering::Relaxed);
            tail.order.store(0, Ordering::Relaxed);
            tail.flags.store(0, Ordering::Release);
        }
        let head = &descs[idx as usize];
        head.refcount.store(1, Ordering::Release);
        head.order.store(order as u8, Ordering::Relaxed);
        let flags = if order > 0 { FLAG_COMPOUND } else { 0 };
        head.flags.store(flags, Ordering::Release);
    }

    fn coalesce_buddies<F1, F2>(
        &mut self,
        descs: &[PageDesc],
        zone: usize,
        mut idx: u32,
        mut order: usize,
        idx_to_pfn: &F1,
        pfn_to_idx: &F2,
    ) -> (u32, usize)
    where
        F1: Fn(u32) -> Option<u64>,
        F2: Fn(u64) -> Option<u32>,
    {
        while order < MAX_ORDER {
            let Some(pfn) = idx_to_pfn(idx) else {
                break;
            };
            let Some(buddy_idx) = pfn_to_idx(pfn ^ (1u64 << order)) else {
                break;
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
        (idx, order)
    }

    /// Free a block of `order` starting at `idx`, coalescing with free buddies.
    /// Returns `false` if refused (double-free, cached frame, or reserved frame).
    pub fn free_block<F1, F2>(
        &mut self,
        descs: &[PageDesc],
        idx: u32,
        order: usize,
        idx_to_pfn: &F1,
        pfn_to_idx: &F2,
    ) -> bool
    where
        F1: Fn(u32) -> Option<u64>,
        F2: Fn(u64) -> Option<u32>,
    {
        let flags = descs[idx as usize].load_flags();
        if (flags & (FLAG_FREE | FLAG_CACHED)) != 0 {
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
        let (merged_idx, merged_order) =
            self.coalesce_buddies(descs, zone, idx, order, idx_to_pfn, pfn_to_idx);
        self.list_push(descs, zone, merged_order, merged_idx);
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

/// Per-core single-frame cache (batch 32) to avoid global lock contention.
struct CoreCache {
    frames: [u64; PER_CORE_BATCH],
    zones: [u8; PER_CORE_BATCH],
    count: usize,
}

impl CoreCache {
    const fn new() -> Self {
        Self {
            frames: [0; PER_CORE_BATCH],
            zones: [0; PER_CORE_BATCH],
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

    fn push(&mut self, paddr: PhysAddr, zone: u8) -> bool {
        if self.count >= PER_CORE_BATCH {
            return false;
        }
        self.frames[self.count] = paddr.0;
        self.zones[self.count] = zone;
        self.count += 1;
        true
    }
}

/// Per-core lock + cache slot so order-0 alloc/free avoids `BUDDY.lock`.
struct LockedCoreCache {
    lock: IrqSpinLock,
    cache: core::cell::UnsafeCell<CoreCache>,
}

// SAFETY: `cache` is always accessed under `lock`.
unsafe impl Sync for LockedCoreCache {}

impl LockedCoreCache {
    const fn new() -> Self {
        Self {
            lock: IrqSpinLock::new(),
            cache: core::cell::UnsafeCell::new(CoreCache::new()),
        }
    }
}

/// Global buddy allocator protected by an IRQ-safe spinlock.
struct GlobalBuddy {
    lock: IrqSpinLock,
    state: core::cell::UnsafeCell<BuddyState>,
    caches: [LockedCoreCache; MAX_CORES],
}

// SAFETY: access to `state` is serialized by `lock`, and each cache by its own lock.
unsafe impl Sync for GlobalBuddy {}

static BUDDY: GlobalBuddy = GlobalBuddy {
    lock: IrqSpinLock::new(),
    state: core::cell::UnsafeCell::new(BuddyState::new()),
    caches: [const { LockedCoreCache::new() }; MAX_CORES],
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

fn free_ram_range_excluding(
    state: &mut BuddyState,
    descs: &[PageDesc],
    r: &PhysRange,
    min_pfn: u64,
    arr_start: u64,
    arr_end: u64,
) {
    let r_start = (r.start >> PAGE_SHIFT).max(min_pfn);
    let r_end = r.end >> PAGE_SHIFT;
    if r_start >= r_end {
        return;
    }
    let pfn_to_idx = |pfn| page::phys_to_idx(PhysAddr::new(pfn << PAGE_SHIFT));
    if r_end <= arr_start || r_start >= arr_end {
        state.add_free_range(descs, r_start, r_end, &pfn_to_idx);
        return;
    }
    if r_start < arr_start {
        state.add_free_range(descs, r_start, arr_start, &pfn_to_idx);
    }
    if arr_end < r_end {
        state.add_free_range(descs, arr_end, r_end, &pfn_to_idx);
    }
}

/// Initialize the buddy allocator from `ram` ranges, skipping everything below
/// `first_free_phys` and the `array_reserved` range holding `PageDesc`s.
///
/// # Safety
/// Call once during single-threaded boot after `page::init`.
pub unsafe fn init(ram: &[PhysRange], first_free_phys: u64, array_reserved: PhysRange) {
    let descs = global_descs();
    let daif = BUDDY.lock.lock();
    // SAFETY: protected by `BUDDY.lock`.
    let state = unsafe { &mut *BUDDY.state.get() };
    state.first_free_pfn = (first_free_phys.next_multiple_of(PAGE_SIZE) >> PAGE_SHIFT) as usize;
    state.total_frames = descs.len();

    let arr_start = array_reserved.start >> PAGE_SHIFT;
    let arr_end = array_reserved.end >> PAGE_SHIFT;
    let min_pfn = state.first_free_pfn as u64;
    for r in ram {
        free_ram_range_excluding(state, descs, r, min_pfn, arr_start, arr_end);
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

fn pop_cached_frame() -> Option<PhysAddr> {
    let slot = &BUDDY.caches[current_core()];
    let c_daif = slot.lock.lock();
    // SAFETY: protected by `slot.lock`.
    let cache = unsafe { &mut *slot.cache.get() };
    let pa = cache.pop();
    slot.lock.unlock(c_daif);
    if let Some(pa) = pa {
        if let Some(desc) = page::desc_for_phys(pa) {
            desc.clear_flag(FLAG_CACHED);
            desc.refcount.store(1, Ordering::Release);
        }
    }
    pa
}

fn alloc_frames_inner(order: usize, zone: Zone, allow_reserve: bool) -> Option<PhysAddr> {
    if !is_initialized() {
        return None;
    }
    if order == 0 && zone == Zone::Normal && !allow_reserve {
        if let Some(pa) = pop_cached_frame() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            return Some(pa);
        }
    }
    let descs = global_descs();
    let daif = BUDDY.lock.lock();
    // SAFETY: protected by `BUDDY.lock`.
    let state = unsafe { &mut *BUDDY.state.get() };
    let idx = state.alloc_block(descs, order, zone, allow_reserve);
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

fn try_push_cached_frame(paddr: PhysAddr, desc: &PageDesc) -> Result<bool, ()> {
    let flags = desc.load_flags();
    if (flags & (FLAG_FREE | FLAG_CACHED)) != 0 {
        debug_assert!(
            false,
            "[buddy] double free of cached/free phys {:#x}",
            paddr.0
        );
        return Err(());
    }
    if (flags & FLAG_RESERVED) != 0 {
        debug_assert!(false, "[buddy] free of reserved phys {:#x}", paddr.0);
        return Err(());
    }
    let slot = &BUDDY.caches[current_core()];
    let c_daif = slot.lock.lock();
    // SAFETY: protected by `slot.lock`.
    let cache = unsafe { &mut *slot.cache.get() };
    let pushed = cache.push(paddr, desc.zone);
    if pushed {
        desc.set_flag(FLAG_CACHED);
        desc.refcount.store(0, Ordering::Release);
    }
    slot.lock.unlock(c_daif);
    Ok(pushed)
}

fn try_free_cached(paddr: PhysAddr, desc: &PageDesc) -> bool {
    match try_push_cached_frame(paddr, desc) {
        Ok(true) => {
            FREE_COUNT.fetch_add(1, Ordering::Relaxed);
            true
        }
        Err(()) => {
            println!(
                "[buddy] refused invalid free of phys {:#x} order 0",
                paddr.0
            );
            true
        }
        Ok(false) => false,
    }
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
    if order == 0 && try_free_cached(paddr, &descs[idx as usize]) {
        return;
    }
    let daif = BUDDY.lock.lock();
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
    BUDDY.lock.unlock(daif);
    for slot in &BUDDY.caches {
        let c_daif = slot.lock.lock();
        // SAFETY: protected by `slot.lock`.
        let c = unsafe { &*slot.cache.get() };
        s.free_frames += c.count;
        s.allocated_frames = s.allocated_frames.saturating_sub(c.count);
        for i in 0..c.count {
            s.zone_free[c.zones[i] as usize] += 1;
        }
        slot.lock.unlock(c_daif);
    }
    s
}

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
        use std::collections::BTreeSet;
        let base_pfn = 0x1000u64;
        let count = 2048usize;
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
        let initial_lists = buddy.free_lists;

        let mut model = BTreeSet::new();
        let mut live = Vec::new();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next_rand = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for _ in 0..3000 {
            if next_rand() % 2 == 0 || live.is_empty() {
                let order = (next_rand() % (NUM_ORDERS as u64)) as usize;
                let zone = match next_rand() % 3 {
                    0 => Zone::Low,
                    1 => Zone::Dma32,
                    _ => Zone::Normal,
                };
                if let Some(idx) = buddy.alloc_block(&descs, order, zone, false) {
                    let pfn = idx_to_pfn(idx).unwrap();
                    let len = 1u64 << order;
                    for off in 0..len {
                        assert!(model.insert(pfn + off), "overlapping PFN allocated");
                    }
                    let pa = pfn << PAGE_SHIFT;
                    match zone {
                        Zone::Low => assert!(pa < page::ZONE_LOW_LIMIT),
                        Zone::Dma32 => assert!(pa < page::ZONE_DMA32_LIMIT),
                        Zone::Normal => {}
                    }
                    live.push((idx, order));
                }
            } else {
                let pos = (next_rand() as usize) % live.len();
                let (idx, order) = live.swap_remove(pos);
                let pfn = idx_to_pfn(idx).unwrap();
                for off in 0..(1u64 << order) {
                    assert!(model.remove(&(pfn + off)));
                }
                assert!(buddy.free_block(&descs, idx, order, &idx_to_pfn, &pfn_to_idx));
            }
        }
        for (idx, order) in live {
            assert!(buddy.free_block(&descs, idx, order, &idx_to_pfn, &pfn_to_idx));
        }
        assert_eq!(buddy.free_frames, initial_free);
        assert_eq!(buddy.free_lists, initial_lists);
    }

    #[test]
    fn exhaustion_respects_one_percent_reserve() {
        let base_pfn = 0x100u64;
        let count = 200usize;
        let descs = make_descs(count, base_pfn);
        let mut buddy = BuddyState::new();
        buddy.total_frames = count;
        let pfn_to_idx = |pfn: u64| {
            let off = pfn.checked_sub(base_pfn)?;
            (off < count as u64).then_some(off as u32)
        };
        buddy.add_free_range(&descs, base_pfn, base_pfn + count as u64, &pfn_to_idx);
        buddy.reserve_frames = 2;

        let mut got = 0;
        while buddy.alloc_block(&descs, 0, Zone::Normal, false).is_some() {
            got += 1;
        }
        assert_eq!(got, 198);
        assert!(buddy.alloc_block(&descs, 0, Zone::Normal, true).is_some());
    }

    #[test]
    fn odd_holes_and_tail_frames_not_reserved() {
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
        // Simulate allocate_contiguous(9) -> order 4 (16 frames), return [9..16), free 0..9 individually.
        let idx = buddy.alloc_block(&descs, 4, Zone::Normal, false).unwrap();
        for off in 9..16 {
            assert!(buddy.free_block(&descs, idx + off, 0, &idx_to_pfn, &pfn_to_idx));
        }
        for off in 0..9 {
            assert!(!descs[(idx + off) as usize].has_flag(FLAG_RESERVED));
            assert!(buddy.free_block(&descs, idx + off, 0, &idx_to_pfn, &pfn_to_idx));
        }
        assert_eq!(buddy.free_frames, 44);
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "double free")]
    fn double_free_panics_in_debug() {
        let base_pfn = 0x10u64;
        let count = 16usize;
        let descs = make_descs(count, base_pfn);
        let idx_to_pfn = |idx: u32| Some(base_pfn + idx as u64);
        let pfn_to_idx = |pfn: u64| {
            let off = pfn.checked_sub(base_pfn)?;
            (off < count as u64).then_some(off as u32)
        };
        let mut buddy = BuddyState::new();
        buddy.total_frames = count;
        buddy.add_free_range(&descs, base_pfn, base_pfn + count as u64, &pfn_to_idx);
        let idx = buddy.alloc_block(&descs, 0, Zone::Normal, false).unwrap();
        assert!(buddy.free_block(&descs, idx, 0, &idx_to_pfn, &pfn_to_idx));
        let _ = buddy.free_block(&descs, idx, 0, &idx_to_pfn, &pfn_to_idx);
    }

    #[test]
    fn core_cache_records_zone_and_flags_on_4gb_layout() {
        let pa = PhysAddr::new(page::ZONE_LOW_LIMIT + PAGE_SIZE); // ZONE_DMA32 (4 GiB layout)
        let desc = PageDesc {
            refcount: AtomicU32::new(1),
            mapcount: AtomicI32::new(0),
            flags: AtomicU16::new(0),
            order: AtomicU8::new(0),
            zone: page::zone_for_phys(pa.0),
            next_free: AtomicU32::new(DESC_NONE),
        };
        let mut cache = CoreCache::new();
        assert_eq!(desc.zone, ZONE_DMA32);
        assert!(cache.push(pa, desc.zone));
        desc.set_flag(FLAG_CACHED);
        assert!(desc.has_flag(FLAG_CACHED));
        assert_eq!(cache.zones[0], ZONE_DMA32);
        assert_eq!(cache.pop(), Some(pa));
        desc.clear_flag(FLAG_CACHED);
        assert!(!desc.has_flag(FLAG_CACHED));
    }
}
