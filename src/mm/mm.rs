//! Per-process virtual address space descriptor (`Mm`).
//!
//! Shared across threads via `Arc<MmLock>` and protected by a single lock.
//! Tracks VMAs, ASID, root page table, `brk`, randomized `mmap_base` and
//! `stack_top`, RSS counters, and `mlock` accounting.

use crate::mm::vma::{VmaTree, PAGE_MASK, PAGE_SIZE};
use crate::sync::spinlock::Spinlock;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;

/// Sleeping mutex protecting a shared `Mm` on AArch64 (K2a `sync::mutex::Mutex`).
#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
pub type MmLock = crate::sync::mutex::Mutex<Mm>;

/// Global per-PID `Mm` registry. Outer lock is always dropped before locking
/// any individual `Arc<Spinlock<Mm>>` to avoid lock-ordering cycles.
static MM_REGISTRY: Spinlock<BTreeMap<u64, Arc<Spinlock<Mm>>>> = Spinlock::new(BTreeMap::new());

/// Attach an `Mm` to `pid`.
pub fn attach_mm(pid: u64, mm: Arc<Spinlock<Mm>>) {
    MM_REGISTRY.lock().insert(pid, mm);
}

/// Look up the `Arc<Spinlock<Mm>>` attached to `pid`.
pub fn get_mm(pid: u64) -> Option<Arc<Spinlock<Mm>>> {
    MM_REGISTRY.lock().get(&pid).cloned()
}

/// Remove the `Mm` entry for `pid`.
pub fn detach_mm(pid: u64) {
    MM_REGISTRY.lock().remove(&pid);
}

/// Clone `parent_pid`'s `Mm` metadata for a forked child and attach it to `child_pid`.
pub fn clone_mm_for_fork(parent_pid: u64, child_pid: u64, child_root_phys: u64, child_asid: u16) {
    let cloned = if let Some(parent_arc) = get_mm(parent_pid) {
        parent_arc
            .lock()
            .clone_for_fork(child_root_phys, child_asid)
    } else {
        Mm::new_randomized(child_root_phys, child_asid, child_root_phys ^ child_pid)
    };
    attach_mm(child_pid, Arc::new(Spinlock::new(cloned)));
}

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

    /// Collect virtual address ranges in this `Mm` that map `inode` past `new_size`
    /// so `truncate()` can unmap them.
    pub fn truncated_file_ranges(&self, inode: u64, new_size: u64) -> alloc::vec::Vec<(u64, u64)> {
        let mut out = alloc::vec::Vec::new();
        for vma in self.vmas.iter() {
            if let crate::mm::vma::VmaBacking::File {
                inode: v_ino,
                offset,
                ..
            } = vma.backing
            {
                if v_ino != inode {
                    continue;
                }
                let vma_end_off = offset.saturating_add(vma.len());
                if vma_end_off <= new_size {
                    continue;
                }
                let cut_delta = new_size.saturating_sub(offset);
                let cut_va = (vma.start + cut_delta + PAGE_SIZE - 1) & !PAGE_MASK;
                if cut_va < vma.end {
                    out.push((cut_va, vma.end - cut_va));
                }
            }
        }
        out
    }

    /// Map an anonymous or file-backed VMA (supports `fixed` and `noreplace`).
    #[allow(clippy::too_many_arguments)]
    pub fn mmap_vma(
        &mut self,
        hint: u64,
        len: u64,
        prot: crate::mm::vma::VmaProt,
        flags: crate::mm::vma::VmaFlags,
        backing: crate::mm::vma::VmaBacking,
        fixed: bool,
        noreplace: bool,
    ) -> Result<u64, crate::mm::vma::VmaError> {
        let size = (len
            .checked_add(PAGE_SIZE - 1)
            .ok_or(crate::mm::vma::VmaError::InvalidRange)?)
            & !PAGE_MASK;
        if size == 0 {
            return Err(crate::mm::vma::VmaError::InvalidRange);
        }
        let start = if fixed || noreplace {
            hint & !PAGE_MASK
        } else {
            self.vmas
                .find_gap_top_down(
                    crate::mm::vma::USER_MIN_ADDR,
                    self.mmap_base,
                    size,
                    PAGE_SIZE,
                )
                .ok_or(crate::mm::vma::VmaError::NoSpace)?
        };
        let end = start.saturating_add(size);
        if fixed {
            let _ = self.vmas.unmap(start, end);
        } else if noreplace && self.vmas.find(start).is_some() {
            return Err(crate::mm::vma::VmaError::AddressInUse);
        }
        let vma = crate::mm::vma::Vma {
            start,
            end,
            prot,
            flags,
            backing,
        };
        self.vmas.insert(vma)?;
        Ok(start)
    }

    /// Unmap `[addr, addr + len)` from the VMA tree.
    pub fn munmap_vma(&mut self, addr: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        let start = addr & !PAGE_MASK;
        let end = start.saturating_add((len + PAGE_SIZE - 1) & !PAGE_MASK);
        let _ = self.vmas.unmap(start, end);
        true
    }

    /// Change protection flags on `[addr, addr + len)`.
    pub fn mprotect_vma(
        &mut self,
        addr: u64,
        len: u64,
        prot: crate::mm::vma::VmaProt,
    ) -> Result<(), crate::mm::vma::VmaError> {
        if len == 0 || (addr & PAGE_MASK) != 0 {
            return Err(crate::mm::vma::VmaError::InvalidRange);
        }
        let end = addr.saturating_add((len + PAGE_SIZE - 1) & !PAGE_MASK);
        self.vmas.protect(addr, end, prot)
    }

    /// Resize or move a mapping via `mremap`.
    pub fn mremap_vma(
        &mut self,
        old_addr: u64,
        old_len: u64,
        new_len: u64,
        may_move: bool,
    ) -> Result<u64, crate::mm::vma::VmaError> {
        let old_aligned = (old_len + PAGE_SIZE - 1) & !PAGE_MASK;
        let new_aligned = (new_len + PAGE_SIZE - 1) & !PAGE_MASK;
        self.vmas
            .mremap(old_addr, old_aligned, new_aligned, self.mmap_base, may_move)
    }

    /// Account locked pages for `mlock(addr, len)`.
    pub fn mlock_range(&mut self, len: u64) -> u64 {
        let pages = (len.saturating_add(PAGE_SIZE - 1)) / PAGE_SIZE;
        self.mlock_pages = self.mlock_pages.saturating_add(pages);
        self.mlock_pages
    }

    /// Release accounted locked pages for `munlock(addr, len)`.
    pub fn munlock_range(&mut self, len: u64) -> u64 {
        let pages = (len.saturating_add(PAGE_SIZE - 1)) / PAGE_SIZE;
        self.mlock_pages = self.mlock_pages.saturating_sub(pages);
        self.mlock_pages
    }

    /// Clone virtual memory metadata for `fork()` bound to a new root and ASID.
    pub fn clone_for_fork(&self, child_root_phys: u64, child_asid: u16) -> Self {
        Self {
            root_phys: child_root_phys,
            asid: child_asid,
            vmas: self.vmas.clone(),
            brk_start: self.brk_start,
            brk: self.brk,
            mmap_base: self.mmap_base,
            stack_top: self.stack_top,
            mlock_pages: 0,
            rss_anon: self.rss_anon,
            rss_file: self.rss_file,
            rss_shmem: self.rss_shmem,
        }
    }
}

/// Candidate process evaluated by the OOM killer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OomCandidate {
    pub pid: u64,
    pub private_rss_pages: u64,
    pub is_desktop: bool,
}

/// Select the OOM victim: largest private RSS, never PID 1 and never the desktop.
pub fn select_oom_victim(candidates: &[OomCandidate]) -> Option<u64> {
    candidates
        .iter()
        .filter(|c| c.pid > 1 && !c.is_desktop && c.private_rss_pages > 0)
        .max_by_key(|c| c.private_rss_pages)
        .map(|c| c.pid)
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

    #[test]
    fn oom_victim_skips_pid1_and_desktop() {
        let list = [
            OomCandidate {
                pid: 1,
                private_rss_pages: 900,
                is_desktop: false,
            },
            OomCandidate {
                pid: 2,
                private_rss_pages: 800,
                is_desktop: true,
            },
            OomCandidate {
                pid: 5,
                private_rss_pages: 300,
                is_desktop: false,
            },
            OomCandidate {
                pid: 9,
                private_rss_pages: 500,
                is_desktop: false,
            },
        ];
        assert_eq!(select_oom_victim(&list), Some(9));
    }

    #[test]
    fn truncated_file_ranges_reports_tail_pages() {
        let mut mm = Mm::new_randomized(0x1000, 1, 0);
        let vma = crate::mm::vma::Vma {
            start: 0x5_0000,
            end: 0x5_4000,
            prot: crate::mm::vma::VmaProt::READ,
            flags: crate::mm::vma::VmaFlags::SHARED,
            backing: crate::mm::vma::VmaBacking::File {
                inode: 42,
                offset: 0,
                file_size: 4 * PAGE_SIZE,
            },
        };
        assert!(mm.vmas.insert(vma).is_ok());
        assert_eq!(
            mm.truncated_file_ranges(42, PAGE_SIZE),
            alloc::vec![(0x5_1000, 3 * PAGE_SIZE)]
        );
    }

    #[test]
    fn mm_syscall_helpers_roundtrip() {
        use crate::mm::vma::{VmaBacking, VmaFlags, VmaProt};
        let mut mm = Mm::new_randomized(0x1000, 1, 0);
        let rw = VmaProt::from_bits(VmaProt::READ.bits() | VmaProt::WRITE.bits());
        let addr = mm
            .mmap_vma(
                0x20_0000,
                2 * PAGE_SIZE,
                rw,
                VmaFlags::PRIVATE,
                VmaBacking::Anon,
                false,
                true,
            )
            .expect("fixed noreplace map");
        assert_eq!(addr, 0x20_0000);
        assert!(mm
            .mmap_vma(
                0x20_0000,
                PAGE_SIZE,
                VmaProt::READ,
                VmaFlags::PRIVATE,
                VmaBacking::Anon,
                false,
                true,
            )
            .is_err());
        assert!(mm.mprotect_vma(0x20_0000, PAGE_SIZE, VmaProt::READ).is_ok());
        assert_eq!(mm.mlock_range(2 * PAGE_SIZE), 2);
        assert_eq!(mm.munlock_range(PAGE_SIZE), 1);
        assert!(mm.munmap_vma(0x20_0000, 2 * PAGE_SIZE));
    }
}
