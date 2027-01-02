//! 16-bit ASID allocator with generation rollover (ADR 0003 step K2b).
//!
//! Each process address space receives an [`Asid`] paired with a 64-bit
//! generation number. When all usable 16-bit ASIDs in the current generation
//! have been handed out, the allocator bumps the generation, preserves every
//! ASID currently active on an online core, and signals the caller to issue an
//! inner-shareable TLB flush (`tlbi vmalle1is; dsb ish; isb`).

/// Maximum number of logical CPU cores tracked for active ASIDs.
pub const MAX_CORES: usize = 4;

/// ASID 0 is reserved for the kernel / invalid state.
pub const ASID_RESERVED: u16 = 0;

/// Number of addressable 16-bit ASID values (`0..=65535`).
pub const ASID_SPACE: u32 = 65_536;

/// An allocated address-space identifier paired with its generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asid {
    /// Hardware 16-bit ASID value (`1..=max_asid`).
    pub value: u16,
    /// Generation in which `value` is valid.
    pub generation: u64,
}

impl Asid {
    /// Returns true if this ASID belongs to the given generation.
    #[must_use]
    pub const fn is_current(&self, current_gen: u64) -> bool {
        self.generation == current_gen
    }
}

/// Outcome of requesting an ASID for an address space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocResult {
    /// The assigned ASID (always valid in the allocator's current generation).
    pub asid: Asid,
    /// True when the allocator rolled over and the caller must execute
    /// `tlbi vmalle1is; dsb ish; isb` to invalidate stale translations.
    pub needs_tlb_flush_all: bool,
}

/// Pure, host-testable 16-bit ASID allocator with generation rollover.
pub struct AsidAllocator {
    generation: u64,
    next_asid: u16,
    max_asid: u16,
    active_per_core: [Option<u16>; MAX_CORES],
}

impl AsidAllocator {
    /// Creates a new allocator using the full 16-bit range `1..=65535`.
    #[must_use]
    pub const fn new() -> Self {
        Self::with_max(u16::MAX)
    }

    /// Creates an allocator capped at `max_asid` (clamped to at least 1).
    #[must_use]
    pub const fn with_max(max_asid: u16) -> Self {
        let cap = if max_asid == 0 { 1 } else { max_asid };
        Self {
            generation: 1,
            next_asid: 1,
            max_asid: cap,
            active_per_core: [None; MAX_CORES],
        }
    }

    /// Returns the current generation counter.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Records the ASID currently loaded into `TTBR0_EL1` on `core`.
    pub fn set_active(&mut self, core: usize, asid: Option<u16>) {
        if let Some(slot) = self.active_per_core.get_mut(core) {
            *slot = asid;
        }
    }

    /// Returns the ASID recorded as active on `core`.
    #[must_use]
    pub fn active(&self, core: usize) -> Option<u16> {
        self.active_per_core.get(core).copied().flatten()
    }

    /// Ensures `existing` is valid in the current generation, reusing it when
    /// possible or allocating a fresh ASID otherwise.
    pub fn acquire(&mut self, existing: Option<Asid>) -> AllocResult {
        if let Some(asid) = existing {
            if asid.value != ASID_RESERVED && asid.is_current(self.generation) {
                return AllocResult {
                    asid,
                    needs_tlb_flush_all: false,
                };
            }
        }
        self.allocate_fresh()
    }

    /// Allocates a fresh ASID, rolling over the generation if exhausted.
    fn allocate_fresh(&mut self) -> AllocResult {
        let mut flushed = false;
        loop {
            if let Some(value) = self.find_free_in_gen() {
                return AllocResult {
                    asid: Asid {
                        value,
                        generation: self.generation,
                    },
                    needs_tlb_flush_all: flushed,
                };
            }
            self.rollover();
            flushed = true;
        }
    }

    fn find_free_in_gen(&mut self) -> Option<u16> {
        let mut candidate = self.next_asid;
        while candidate <= self.max_asid {
            self.next_asid = candidate.saturating_add(1);
            if candidate == self.max_asid {
                self.next_asid = self.max_asid.saturating_add(1);
            }
            if !self.is_active_anywhere(candidate) {
                return Some(candidate);
            }
            if candidate == u16::MAX {
                break;
            }
            candidate += 1;
        }
        None
    }

    fn is_active_anywhere(&self, value: u16) -> bool {
        self.active_per_core.iter().any(|slot| *slot == Some(value))
    }

    fn rollover(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.generation = 1;
        }
        self.next_asid = 1;
    }
}

impl Default for AsidAllocator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_allocation_starts_at_one_and_increments() {
        let mut alloc = AsidAllocator::new();
        let a = alloc.acquire(None);
        let b = alloc.acquire(None);
        assert_eq!(a.asid.value, 1);
        assert_eq!(b.asid.value, 2);
        assert!(!a.needs_tlb_flush_all);
        assert!(!b.needs_tlb_flush_all);
    }

    #[test]
    fn reuses_asid_within_same_generation() {
        let mut alloc = AsidAllocator::new();
        let first = alloc.acquire(None);
        let reused = alloc.acquire(Some(first.asid));
        assert_eq!(reused.asid, first.asid);
        assert!(!reused.needs_tlb_flush_all);
    }

    #[test]
    fn rollover_increments_generation_and_requests_flush() {
        let mut alloc = AsidAllocator::with_max(2);
        let a1 = alloc.acquire(None);
        let a2 = alloc.acquire(None);
        assert!(!a1.needs_tlb_flush_all);
        assert!(!a2.needs_tlb_flush_all);
        let a3 = alloc.acquire(None);
        assert!(a3.needs_tlb_flush_all);
        assert_eq!(a3.asid.generation, 2);
        assert_eq!(a3.asid.value, 1);
        // Old generation ASID is reallocated in generation 2.
        let renewed = alloc.acquire(Some(a2.asid));
        assert_eq!(renewed.asid.generation, 2);
        assert_eq!(renewed.asid.value, 2);
    }

    #[test]
    fn rollover_preserves_active_asids() {
        let mut alloc = AsidAllocator::with_max(3);
        alloc.set_active(0, Some(1));
        alloc.set_active(1, Some(2));
        let r = alloc.acquire(None);
        assert_eq!(r.asid.value, 3);
        assert!(!r.needs_tlb_flush_all);
        let r2 = alloc.acquire(None);
        assert!(r2.needs_tlb_flush_all);
        assert_eq!(r2.asid.value, 3);
    }

    #[test]
    fn generation_wraparound_skips_zero() {
        let mut alloc = AsidAllocator::with_max(1);
        alloc.generation = u64::MAX;
        alloc.next_asid = 2;
        let r = alloc.acquire(None);
        assert!(r.needs_tlb_flush_all);
        assert_eq!(r.asid.generation, 1);
        assert_eq!(r.asid.value, 1);
    }
}
