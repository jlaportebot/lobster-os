//! Memory management module

pub mod asid;
pub mod aspace;
pub mod buddy;
pub mod cache;
pub mod devmap;
pub mod frame_alloc;
pub mod heap;
pub mod kmap;
pub mod mmu;
pub mod oom;
pub mod page;
pub mod paging;
pub mod process_vmem;
pub mod ramlist;
pub mod slab;
pub mod vmem;
pub mod vmmap;

/// Physical address
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PhysAddr(pub u64);

/// Virtual address
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct VirtAddr(pub u64);

impl PhysAddr {
    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }
    pub const fn as_u64(&self) -> u64 {
        self.0
    }
    pub const fn as_usize(&self) -> usize {
        self.0 as usize
    }
    pub const fn align_up(&self, align: u64) -> Self {
        Self((self.0 + align - 1) & !(align - 1))
    }
    pub const fn align_down(&self, align: u64) -> Self {
        Self(self.0 & !(align - 1))
    }
    pub const fn is_aligned(&self, align: u64) -> bool {
        self.0 & (align - 1) == 0
    }
}

impl VirtAddr {
    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }
    pub const fn as_u64(&self) -> u64 {
        self.0
    }
    pub const fn as_usize(&self) -> usize {
        self.0 as usize
    }
    pub const fn as_ptr<T>(&self) -> *const T {
        self.0 as *const T
    }
    pub const fn as_mut_ptr<T>(&self) -> *mut T {
        self.0 as *mut T
    }
    pub const fn align_up(&self, align: u64) -> Self {
        Self((self.0 + align - 1) & !(align - 1))
    }
    pub const fn align_down(&self, align: u64) -> Self {
        Self(self.0 & !(align - 1))
    }
}

/// Page size (4KB)
pub const PAGE_SIZE: u64 = 4096;
pub const PAGE_SHIFT: u64 = 12;

// The layout of a process's half of the address space (ADR 0003), in one place.

/// Lowest address a process may use.
pub const USER_WINDOW_START: u64 = 0x1_0000;
/// One past the highest address a process may use.
pub const USER_WINDOW_END: u64 = 0x7FFF_FFFF_F000;
/// Load base of position-independent programs; the in-tree programs link here.
pub const USER_CODE_START: u64 = 0x1000_0000;
/// Start of a process's heap.
pub const USER_HEAP_START: u64 = 0x2000_0000;
/// Top of the initial user stack, which grows down.
pub const USER_STACK_TOP: u64 = 0x7F00_0000;
/// Bytes of user stack mapped at load.
pub const USER_STACK_SIZE: u64 = 0x10_0000;

/// Kernel address space layout
/// BCM2712 has up to 8GB RAM mapped starting at physical 0x0.
/// We use a direct physical map at a high virtual address.
/// Start of kernel virtual address space (TTBR1, upper half)
pub const KERNEL_VIRT_START: u64 = 0xFFFF_0000_0000_0000;

/// Direct physical memory map offset — maps phys 0x0 → this VA
pub const PHYS_MAP_OFFSET: u64 = 0xFFFF_8000_0000_0000;

/// Convert physical address to direct-mapped virtual address
#[inline]
pub const fn phys_to_virt(paddr: PhysAddr) -> VirtAddr {
    VirtAddr::new(paddr.0 + PHYS_MAP_OFFSET)
}

/// Physical address behind a kernel address, or `None` when it is not in the
/// linear map: heap, device-window and user addresses have no fixed offset,
/// so handing one to hardware would be a silent corruption.
#[inline]
#[must_use]
pub const fn virt_to_phys(vaddr: VirtAddr) -> Option<PhysAddr> {
    if vaddr.0 >= PHYS_MAP_OFFSET && vaddr.0 < HEAP_START {
        Some(PhysAddr::new(vaddr.0 - PHYS_MAP_OFFSET))
    } else {
        None
    }
}

/// Kernel image virtual addresses (identity-mapped at first, then switched)
pub const KERNEL_IMAGE_START: u64 = 0xFFFF_8000_0008_0000;

/// Heap area: 256MB starting after kernel image area
pub const HEAP_START: u64 = 0xFFFF_9000_0000_0000;
pub const HEAP_SIZE: u64 = 256 * 1024 * 1024; // 256 MB

/// Device memory (MMIO) is mapped at a fixed high address
pub const DEVICE_MAP_START: u64 = 0xFFFF_C000_0000_0000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_map_addresses_convert_both_ways() {
        let pa = PhysAddr::new(0x1234_5000);
        assert_eq!(virt_to_phys(phys_to_virt(pa)), Some(pa));
    }

    #[test]
    fn heap_device_and_user_addresses_have_no_physical_address() {
        for va in [
            HEAP_START,
            DEVICE_MAP_START + 0x7D00_0000,
            0x8_0000,
            0x4000_0000,
        ] {
            assert_eq!(virt_to_phys(VirtAddr::new(va)), None, "{va:#x}");
        }
    }
}
