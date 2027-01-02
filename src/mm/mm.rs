//! Per-process virtual address space descriptor (`Mm`).
//!
//! Shared across threads via `Arc<MmLock>` and protected by a single lock.
//! Tracks VMAs, ASID, root page table, `brk`, randomized `mmap_base` and
//! `stack_top`, RSS counters, and `mlock` accounting.

use crate::mm::vma::{VmaTree, PAGE_MASK, PAGE_SIZE};

/// Canonical base for `mmap_base` randomization (128 TiB - 64 MiB).
pub const MMAP_BASE_TOP: u64 = 0x0000_7FFF_FC00_0000;
/// Maximum random offset applied downward to `mmap_base` (16 MiB).
pub const MMAP_RANDOM_MASK: u64 = 0x00FF_F000;
/// Canonical base for `stack_top` randomization.
pub const STACK_TOP_BASE: u64 = 0x0000_7FFF_FFFF_0000;
/// Maximum random offset applied downward to `stack_top` (1 MiB).
pub const STACK_RANDOM_MASK: u64 = 0x000F_F000;
/// Default `brk` start when not overridden by ELF loader.
pub const DEFAULT_BRK_BASE: u64 = 0x0040_0000;

/// Per-process memory management state.
pub struct Mm {
    /// Physical address of the L0 user page table (0 for host/stub).
    pub root_phys: u64,
    /// Hardware ASID bound to `root_phys`.
    pub asid: u16,
    /// Non-overlapping virtual memory areas.
    pub vmas: VmaTree,
    /// Initial program break (end of data/bss + random offset).
    pub brk_start: u64,
    /// Current program break.
    pub brk: u64,
    /// Upper bound for top-down `mmap` placement (randomized).
    pub mmap_base: u64,
    /// Initial user stack top (randomized).
    pub stack_top: u64,
    /// Number of pages accounted as `mlock`'d.
    pub mlock_pages: u64,
    /// Resident anonymous pages.
    pub rss_anon: u64,
    /// Resident file-backed pages.
    pub rss_file: u64,
    /// Resident shared memory pages.
    pub rss_shmem: u64,
}

impl Mm {
    /// Create a fresh `Mm` with addresses randomized from `rand_seed` (CSPRNG).
    pub fn new_randomized(root_phys: u64, asid: u16, rand_seed: u64) -> Self {
        let mmap_off = rand_seed & MMAP_RANDOM_MASK;
        let stack_off = (rand_seed >> 24) & STACK_RANDOM_MASK;
        let brk_off = (rand_seed >> 44) & 0x000F_F000;
        let brk_start = (DEFAULT_BRK_BASE + brk_off) & !PAGE_MASK;
        Self {
            root_phys,
            asid,
            vmas: VmaTree::new(),
            brk_start,
            brk: brk_start,
            mmap_base: (MMAP_BASE_TOP - mmap_off) & !PAGE_MASK,
            stack_top: (STACK_TOP_BASE - stack_off) & !PAGE_MASK,
            mlock_pages: 0,
            rss_anon: 0,
            rss_file: 0,
            rss_shmem: 0,
        }
    }

    /// Total resident pages across anon, file, and shmem.
    #[inline]
    pub const fn total_rss_pages(&self) -> u64 {
        self.rss_anon + self.rss_file + self.rss_shmem
    }

    /// Private resident pages used by the OOM killer heuristic.
    #[inline]
    pub const fn private_rss_pages(&self) -> u64 {
        self.rss_anon
    }

    /// Update program break within `[brk_start, mmap_base)`.
    pub fn set_brk(&mut self, new_brk: u64) -> u64 {
        if new_brk < self.brk_start {
            return self.brk;
        }
        let aligned = (new_brk + PAGE_SIZE - 1) & !PAGE_MASK;
        if aligned >= self.mmap_base {
            return self.brk;
        }
        self.brk = aligned;
        self.brk
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn randomization_varies_bases_and_keeps_alignment() {
        let a = Mm::new_randomized(0x1000, 1, 0x1234_5678_9ABC_DEF0);
        let b = Mm::new_randomized(0x2000, 2, 0xFEDC_BA98_7654_3210);
        assert_ne!(a.mmap_base, b.mmap_base);
        assert_eq!(a.mmap_base & PAGE_MASK, 0);
        assert_eq!(a.stack_top & PAGE_MASK, 0);
        assert_eq!(a.brk_start & PAGE_MASK, 0);
    }

    #[test]
    fn set_brk_clamps_below_brk_start() {
        let mut mm = Mm::new_randomized(0x1000, 1, 0);
        let start = mm.brk_start;
        assert_eq!(mm.set_brk(0x100), start);
        assert_eq!(mm.set_brk(start + 1), start + PAGE_SIZE);
    }
}
