//! BCM2712 MIP MSI-X interrupt peripheral driver (`brcm,bcm2712-mip-intc`).
//!
//! Matches the register layout of `hw/intc/bcm2712_mip.c`:
//! writing a vector number to `MIP_INT_RAISE` pulses the corresponding SPI line
//! when the vector is unmasked in `MIP_INT_MASK{L,H}_HOST`.

use crate::sync::spinlock::Spinlock;

/// Device tree compatible string for the BCM2712 MIP interrupt controller.
pub const COMPAT_BCM2712_MIP: &str = "brcm,bcm2712-mip-intc";

/// MIP register offsets.
pub const MIP_INT_RAISE: usize = 0x00;
pub const MIP_INT_CLEAR: usize = 0x10;
pub const MIP_INT_MASKL_HOST: usize = 0x40;
pub const MIP_INT_MASKH_HOST: usize = 0x50;
pub const MIP_INT_STATUSL_HOST: usize = 0x80;
pub const MIP_INT_STATUSH_HOST: usize = 0x90;

/// Maximum number of MSI-X vectors managed by a single MIP bank.
pub const MAX_MIP_VECTORS: u32 = 64;

/// Pure vector allocator and mask state tracker for host testing.
#[derive(Debug, Clone, Copy)]
pub struct MipAllocator {
    first_vector: u32,
    num_vectors: u32,
    allocated: u64,
    mask: u64,
}

impl MipAllocator {
    /// Creates an allocator covering `[first_vector, first_vector + num_vectors)`.
    #[must_use]
    pub const fn new(first_vector: u32, num_vectors: u32) -> Self {
        let clamped = if num_vectors > MAX_MIP_VECTORS {
            MAX_MIP_VECTORS
        } else {
            num_vectors
        };
        Self {
            first_vector,
            num_vectors: clamped,
            allocated: 0,
            mask: u64::MAX,
        }
    }

    /// Allocates the next free MSI-X vector number, if available.
    pub fn alloc_vector(&mut self) -> Option<u32> {
        for bit in 0..self.num_vectors {
            let mask = 1u64 << bit;
            if (self.allocated & mask) == 0 {
                self.allocated |= mask;
                return Some(self.first_vector + bit);
            }
        }
        None
    }

    /// Marks `vector` as masked for the host.
    pub fn mask_vector(&mut self, vector: u32) -> bool {
        let Some(bit) = self.vector_bit(vector) else {
            return false;
        };
        self.mask |= 1u64 << bit;
        true
    }

    /// Marks `vector` as unmasked for the host.
    pub fn unmask_vector(&mut self, vector: u32) -> bool {
        let Some(bit) = self.vector_bit(vector) else {
            return false;
        };
        self.mask &= !(1u64 << bit);
        true
    }

    /// Returns `(mask_lo, mask_hi)` ready to program into MIP registers.
    #[must_use]
    pub const fn mask_words(&self) -> (u32, u32) {
        (self.mask as u32, (self.mask >> 32) as u32)
    }

    const fn vector_bit(&self, vector: u32) -> Option<u32> {
        if vector < self.first_vector {
            return None;
        }
        let bit = vector - self.first_vector;
        if bit >= self.num_vectors {
            return None;
        }
        Some(bit)
    }
}

static MIP_ALLOC: Spinlock<MipAllocator> = Spinlock::new(MipAllocator::new(0, MAX_MIP_VECTORS));
static MIP_BASE: Spinlock<u64> = Spinlock::new(0);

/// Record the discovered MIP MMIO base address for mask/unmask register writes.
pub fn set_base(base: u64) {
    *MIP_BASE.lock() = base;
}

#[cfg(target_arch = "aarch64")]
fn flush_mask_mmio(mask_lo: u32, mask_hi: u32) {
    let base = *MIP_BASE.lock();
    if base == 0 {
        return;
    }
    let lo_ptr = (base as usize + MIP_INT_MASKL_HOST) as *mut u32;
    let hi_ptr = (base as usize + MIP_INT_MASKH_HOST) as *mut u32;
    // SAFETY: `base` was recorded from validated FDT discovery for BCM2712 MIP.
    unsafe {
        core::ptr::write_volatile(lo_ptr, mask_lo);
        core::ptr::write_volatile(hi_ptr, mask_hi);
    }
}

/// Allocate an MSI-X vector from the global MIP bank.
#[must_use]
pub fn alloc_msix() -> Option<u32> {
    MIP_ALLOC.lock().alloc_vector()
}

/// Mask an MSI-X vector in software state and hardware `MASK{L,H}_HOST`.
pub fn mask(vector: u32) -> bool {
    let (ok, lo, hi) = {
        let mut alloc = MIP_ALLOC.lock();
        let ok = alloc.mask_vector(vector);
        let (lo, hi) = alloc.mask_words();
        (ok, lo, hi)
    };
    #[cfg(target_arch = "aarch64")]
    if ok {
        flush_mask_mmio(lo, hi);
    }
    #[cfg(not(target_arch = "aarch64"))]
    let _ = (lo, hi);
    ok
}

/// Unmask an MSI-X vector in software state and hardware `MASK{L,H}_HOST`.
pub fn unmask(vector: u32) -> bool {
    let (ok, lo, hi) = {
        let mut alloc = MIP_ALLOC.lock();
        let ok = alloc.unmask_vector(vector);
        let (lo, hi) = alloc.mask_words();
        (ok, lo, hi)
    };
    #[cfg(target_arch = "aarch64")]
    if ok {
        flush_mask_mmio(lo, hi);
    }
    #[cfg(not(target_arch = "aarch64"))]
    let _ = (lo, hi);
    ok
}

/// Return the doorbell address (`INT_RAISE`) for a given MIP MMIO base.
#[must_use]
pub const fn doorbell_addr(mip_base: u64) -> u64 {
    mip_base + MIP_INT_RAISE as u64
}

/// Discover the BCM2712 MIP base address from FDT.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn discover_base(fdt: &crate::dtb::Fdt<'_>) -> Option<u64> {
    crate::platform::match_compatible(fdt, COMPAT_BCM2712_MIP)?
        .first_reg()
        .map(|r| r.base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocates_sequential_vectors_until_full() {
        let mut alloc = MipAllocator::new(10, 2);
        assert_eq!(alloc.alloc_vector(), Some(10));
        assert_eq!(alloc.alloc_vector(), Some(11));
        assert_eq!(alloc.alloc_vector(), None);
    }

    #[test]
    fn masks_and_unmasks_vectors_in_range() {
        let mut alloc = MipAllocator::new(0, 4);
        assert!(alloc.unmask_vector(1));
        assert_eq!(alloc.mask_words().0 & (1 << 1), 0);
        assert!(alloc.mask_vector(1));
        assert_ne!(alloc.mask_words().0 & (1 << 1), 0);
        assert!(!alloc.unmask_vector(4));
    }

    #[test]
    fn computes_doorbell_address() {
        assert_eq!(doorbell_addr(0x10_0013_0000), 0x10_0013_0000);
    }
}
