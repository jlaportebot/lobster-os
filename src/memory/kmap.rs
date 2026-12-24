//! The kernel's own translation tables: the linear map of RAM, in which the
//! image is linked, and the device window.
//!
//! No mapping here is writable and executable at once, and the linear map
//! holds no writable alias of text or read-only data.

use super::paging::{self, TableMem, BLOCK_2M};
use super::{DEVICE_MAP_START, PAGE_SIZE, PHYS_MAP_OFFSET};

/// Valid page: accessed, inner shareable, Normal write-back memory.
const NORMAL_PAGE: u64 = paging::TABLE | (1 << 10) | (3 << 8);
/// Valid page: accessed, outer shareable, Device-nGnRnE memory.
const DEVICE_PAGE: u64 = paging::TABLE | (1 << 10) | (2 << 8) | (1 << 2);
/// AP[2]: read-only at EL1. AP[1] stays clear, so EL0 has no access.
pub const READ_ONLY: u64 = 1 << 7;
/// Never executable at EL1.
pub const PXN: u64 = 1 << 53;
/// Never executable at EL0.
pub const UXN: u64 = 1 << 54;

/// Kernel code: read and execute.
pub const KERNEL_TEXT: u64 = NORMAL_PAGE | READ_ONLY | UXN;
/// Kernel constants: read only.
pub const KERNEL_RODATA: u64 = NORMAL_PAGE | READ_ONLY | PXN | UXN;
/// Everything else in RAM: read and write.
pub const KERNEL_DATA: u64 = NORMAL_PAGE | PXN | UXN;
/// Device registers: read and write.
pub const KERNEL_DEVICE: u64 = DEVICE_PAGE | PXN | UXN;

/// A range of physical addresses, `start..end`.
#[derive(Clone, Copy, Debug)]
pub struct PhysRange {
    /// First byte.
    pub start: u64,
    /// One past the last byte.
    pub end: u64,
}

impl PhysRange {
    fn contains(self, pa: u64) -> bool {
        (self.start..self.end).contains(&pa)
    }
}

/// Where the loaded kernel sits in physical memory.
#[derive(Clone, Copy, Debug)]
pub struct KernelLayout {
    /// Code.
    pub text: PhysRange,
    /// Constants.
    pub rodata: PhysRange,
    /// The guard page below each core's boot stack and emergency stack.
    pub guards: [u64; 8],
    /// End of the image and its stacks: everything below is mapped by page.
    pub image_end: u64,
    /// Bytes of RAM.
    pub ram_size: u64,
}

/// The descriptor attributes of the RAM page at `pa`, or None to leave it
/// unmapped.
fn ram_attrs(layout: &KernelLayout, pa: u64) -> Option<u64> {
    if layout.guards.contains(&pa) {
        None
    } else if layout.text.contains(pa) {
        Some(KERNEL_TEXT)
    } else if layout.rodata.contains(pa) {
        Some(KERNEL_RODATA)
    } else {
        Some(KERNEL_DATA)
    }
}

/// The linear map: pages over the image, 2 MiB blocks over the rest of RAM.
fn map_ram<M: TableMem>(mem: &mut M, root: u64, layout: &KernelLayout) -> Option<()> {
    let paged_end = layout.image_end.next_multiple_of(BLOCK_2M);
    for pa in (0..paged_end).step_by(PAGE_SIZE as usize) {
        if let Some(attrs) = ram_attrs(layout, pa) {
            paging::set_page(mem, root, PHYS_MAP_OFFSET + pa, pa | attrs)?;
        }
    }
    for pa in (paged_end..layout.ram_size).step_by(BLOCK_2M as usize) {
        paging::map_block(mem, root, PHYS_MAP_OFFSET + pa, pa, KERNEL_DATA)?;
    }
    Some(())
}

/// Build the kernel tables under the empty table `root`: the linear map and
/// `devices` (2 MiB aligned) in the device window.
pub fn build<M: TableMem>(
    mem: &mut M,
    root: u64,
    layout: &KernelLayout,
    devices: &[PhysRange],
) -> Option<()> {
    map_ram(mem, root, layout)?;
    for range in devices {
        for pa in (range.start..range.end).step_by(BLOCK_2M as usize) {
            paging::map_block(mem, root, DEVICE_MAP_START + pa, pa, KERNEL_DEVICE)?;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::super::paging::model::Model;
    use super::*;

    const LAYOUT: KernelLayout = KernelLayout {
        text: PhysRange {
            start: 0x8_0000,
            end: 0x20_0000,
        },
        rodata: PhysRange {
            start: 0x20_0000,
            end: 0x24_0000,
        },
        guards: [
            0x2F_0000, 0x2F_5000, 0x2F_A000, 0x2F_F000, 0x30_0000, 0x70_1000, 0xB0_2000, 0xF0_3000,
        ],
        image_end: 0x130_4000,
        ram_size: 0x400_0000,
    };
    const DEVICES: &[PhysRange] = &[PhysRange {
        start: 0x7C00_0000,
        end: 0x7C20_0000,
    }];

    fn built() -> (Model, u64) {
        let mut m = Model::new();
        let root = m.root();
        build(&mut m, root, &LAYOUT, DEVICES).unwrap();
        (m, root)
    }

    fn attrs_at(m: &Model, root: u64, va: u64) -> Option<u64> {
        paging::lookup(m, root, va).map(|(e, _)| e)
    }

    #[test]
    fn nothing_is_both_writable_and_executable() {
        let (mut m, root) = built();
        paging::update_leaves(&mut m, root, &mut |va, e, _| {
            let writable = e & READ_ONLY == 0;
            let executable = e & (PXN) == 0 || e & UXN == 0;
            assert!(!(writable && executable), "{va:#x}: {e:#x}");
            assert_eq!(e & (1 << 6), 0, "EL0 access at {va:#x}");
            e
        });
    }

    #[test]
    fn text_and_rodata_have_no_writable_mapping() {
        let (m, root) = built();
        for pa in (LAYOUT.text.start..LAYOUT.rodata.end).step_by(PAGE_SIZE as usize) {
            let e = attrs_at(&m, root, PHYS_MAP_OFFSET + pa).unwrap();
            assert_ne!(e & READ_ONLY, 0, "{pa:#x}");
            assert_eq!(e & PXN == 0, LAYOUT.text.contains(pa), "{pa:#x}");
        }
    }

    #[test]
    fn guard_pages_are_unmapped_and_their_neighbours_are_not() {
        let (m, root) = built();
        for guard in LAYOUT.guards {
            assert_eq!(attrs_at(&m, root, PHYS_MAP_OFFSET + guard), None);
            assert!(attrs_at(&m, root, PHYS_MAP_OFFSET + guard + PAGE_SIZE).is_some());
        }
    }

    #[test]
    fn ram_and_devices_are_mapped_where_the_address_layout_says() {
        let (m, root) = built();
        for pa in [0, 0x7_F000, LAYOUT.ram_size - PAGE_SIZE] {
            assert!(
                attrs_at(&m, root, PHYS_MAP_OFFSET + pa).is_some(),
                "{pa:#x}"
            );
        }
        assert!(attrs_at(&m, root, PHYS_MAP_OFFSET + LAYOUT.ram_size).is_none());
        let device = attrs_at(&m, root, DEVICE_MAP_START + 0x7C00_0000).unwrap();
        assert_eq!(device & paging::OUT_MASK, 0x7C00_0000);
        assert_ne!(device & PXN, 0);
    }
}
