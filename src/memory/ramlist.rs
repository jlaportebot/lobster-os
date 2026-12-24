//! The RAM the kernel may map and allocate from, worked out from the device
//! tree once. Mapped: the memory nodes, less `/memreserve/`, less `no-map`
//! reserved memory, less whatever is mapped as a device. Free to allocate: the
//! mapped RAM, less the other reserved memory and the device tree itself.

use super::kmap::PhysRange;
use super::PAGE_SIZE;

/// Ranges a list can hold; the boards need fewer than ten.
const MAX_RANGES: usize = 32;
/// Deepest node whose cell sizes are tracked.
const MAX_DEPTH: usize = 16;

const FDT_MAGIC: u32 = 0xD00D_FEED;
const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_NOP: u32 = 4;

/// Byte offsets of the header fields used.
const HEADER_TOTAL_SIZE: usize = 4;
const HEADER_STRUCT: usize = 8;
const HEADER_STRINGS: usize = 12;
const HEADER_RESERVE_MAP: usize = 16;

/// Disjoint physical ranges, page aligned, in address order.
#[derive(Clone, Copy, Debug)]
pub struct RangeList {
    items: [PhysRange; MAX_RANGES],
    len: usize,
}

impl RangeList {
    /// A list of nothing.
    pub const EMPTY: Self = Self {
        items: [PhysRange { start: 0, end: 0 }; MAX_RANGES],
        len: 0,
    };

    /// The ranges, lowest first.
    #[must_use]
    pub fn as_slice(&self) -> &[PhysRange] {
        &self.items[..self.len]
    }

    /// One past the highest byte of RAM.
    #[must_use]
    pub fn end(&self) -> u64 {
        self.as_slice().last().map_or(0, |r| r.end)
    }

    /// Add `range`, keeping the list ordered and disjoint. None when full.
    fn add(&mut self, range: PhysRange) -> Option<()> {
        if range.start >= range.end {
            return Some(());
        }
        self.remove(range)?;
        let at = self.as_slice().partition_point(|r| r.start < range.start);
        self.insert(at, range)
    }

    /// Take `hole` out of every range. None when a split does not fit.
    fn remove(&mut self, hole: PhysRange) -> Option<()> {
        let mut kept = Self::EMPTY;
        for r in self.as_slice() {
            for part in [
                PhysRange {
                    start: r.start,
                    end: r.end.min(hole.start),
                },
                PhysRange {
                    start: r.start.max(hole.end),
                    end: r.end,
                },
            ] {
                if part.start < part.end {
                    kept.insert(kept.len, part)?;
                }
            }
        }
        *self = kept;
        Some(())
    }

    fn insert(&mut self, at: usize, range: PhysRange) -> Option<()> {
        if self.len == MAX_RANGES {
            return None;
        }
        self.items.copy_within(at..self.len, at + 1);
        self.items[at] = range;
        self.len += 1;
        Some(())
    }

    /// Shrink every range to whole pages.
    fn page_aligned(&self) -> Self {
        let mut aligned = Self::EMPTY;
        for r in self.as_slice() {
            let start = r.start.next_multiple_of(PAGE_SIZE);
            let end = r.end & !(PAGE_SIZE - 1);
            if start < end {
                aligned.items[aligned.len] = PhysRange { start, end };
                aligned.len += 1;
            }
        }
        aligned
    }
}

/// The big-endian number of `cells` 32-bit words at `at`.
fn number(blob: &[u8], at: usize, cells: usize) -> Option<u64> {
    let bytes = blob.get(at..at.checked_add(cells * 4)?)?;
    Some(bytes.iter().fold(0, |n, &b| (n << 8) | u64::from(b)))
}

fn word(blob: &[u8], at: usize) -> Option<u32> {
    number(blob, at, 1).map(|n| n as u32)
}

/// The NUL-terminated name at `at`.
fn name_at(blob: &[u8], at: usize) -> Option<&[u8]> {
    let rest = blob.get(at..)?;
    rest.split(|&b| b == 0).next()
}

/// Bytes of the blob the header at the start of `head` declares.
#[must_use]
pub fn blob_size(head: &[u8]) -> Option<usize> {
    if word(head, 0)? != FDT_MAGIC {
        return None;
    }
    word(head, HEADER_TOTAL_SIZE).map(|n| n as usize)
}

/// What the walk knows about one open node.
#[derive(Clone, Copy)]
struct Node<'a> {
    name: &'a [u8],
    address_cells: usize,
    size_cells: usize,
    reg: &'a [u8],
    is_memory: bool,
    no_map: bool,
}

impl<'a> Node<'a> {
    /// A node before its properties: the defaults the specification gives.
    fn new(name: &'a [u8]) -> Self {
        Node {
            name,
            address_cells: 2,
            size_cells: 1,
            reg: &[],
            is_memory: false,
            no_map: false,
        }
    }

    fn read(&mut self, property: &[u8], value: &'a [u8]) {
        match property {
            b"#address-cells" => self.address_cells = word(value, 0).unwrap_or(2) as usize,
            b"#size-cells" => self.size_cells = word(value, 0).unwrap_or(1) as usize,
            b"reg" => self.reg = value,
            b"device_type" => self.is_memory = value == b"memory\0",
            b"no-map" => self.no_map = true,
            _ => {}
        }
    }
}

/// Call `each` for every range of a `reg` value laid out as `parent` says.
fn for_each_reg(
    reg: &[u8],
    parent: &Node,
    each: &mut dyn FnMut(PhysRange) -> Option<()>,
) -> Option<()> {
    let (a, s) = (parent.address_cells, parent.size_cells);
    let entry = (a + s) * 4;
    if entry == 0 {
        return None;
    }
    for at in (0..reg.len()).step_by(entry) {
        let start = number(reg, at, a)?;
        let size = number(reg, at + a * 4, s)?;
        each(PhysRange {
            start,
            end: start.checked_add(size)?,
        })?;
    }
    Some(())
}

/// Call `each` with every closed node and its parents.
fn for_each_node(blob: &[u8], each: &mut dyn FnMut(&[Node]) -> Option<()>) -> Option<()> {
    let strings = word(blob, HEADER_STRINGS)? as usize;
    let mut at = word(blob, HEADER_STRUCT)? as usize;
    let mut path = [Node::new(&[]); MAX_DEPTH];
    let mut depth = 0;
    loop {
        let token = word(blob, at)?;
        at += 4;
        match token {
            FDT_BEGIN_NODE => {
                let name = name_at(blob, at)?;
                at += (name.len() + 4) & !3;
                *path.get_mut(depth)? = Node::new(name);
                depth += 1;
            }
            FDT_END_NODE => {
                each(path.get(..depth)?)?;
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(());
                }
            }
            FDT_PROP => {
                let len = word(blob, at)? as usize;
                let property = name_at(blob, strings + word(blob, at + 4)? as usize)?;
                let value = blob.get(at + 8..at + 8 + len)?;
                path.get_mut(depth.checked_sub(1)?)?.read(property, value);
                at += 8 + ((len + 3) & !3);
            }
            FDT_NOP => {}
            _ => return None,
        }
    }
}

/// Every range of the memory nodes under the root.
fn add_memory(blob: &[u8], list: &mut RangeList) -> Option<()> {
    for_each_node(blob, &mut |path| match path {
        [root, node] if node.is_memory => for_each_reg(node.reg, root, &mut |r| list.add(r)),
        _ => Some(()),
    })
}

/// Take out of `list` the children of `/reserved-memory` whose `no-map` flag
/// equals `no_map`.
fn remove_reserved(blob: &[u8], no_map: bool, list: &mut RangeList) -> Option<()> {
    for_each_node(blob, &mut |path| match path {
        [_, parent, node] if parent.name == b"reserved-memory" && node.no_map == no_map => {
            for_each_reg(node.reg, parent, &mut |r| list.remove(r))
        }
        _ => Some(()),
    })
}

/// Take out the `/memreserve/` entries.
fn remove_memreserve(blob: &[u8], list: &mut RangeList) -> Option<()> {
    let mut at = word(blob, HEADER_RESERVE_MAP)? as usize;
    loop {
        let start = number(blob, at, 2)?;
        let size = number(blob, at + 8, 2)?;
        if start == 0 && size == 0 {
            return Some(());
        }
        list.remove(PhysRange {
            start,
            end: start.checked_add(size)?,
        })?;
        at += 16;
    }
}

/// What the device tree leaves the kernel.
#[derive(Clone, Copy, Debug)]
pub struct Ram {
    /// RAM to map.
    pub mapped: RangeList,
    /// The part of it the frame allocator may hand out.
    pub free: RangeList,
}

/// The usable RAM of the board `blob` describes, with every range of `devices`
/// taken out. `blob_at` is the physical address of the tree itself. None when
/// the tree is malformed or has too many ranges.
#[must_use]
pub fn usable_ram(blob: &[u8], blob_at: u64, devices: &[PhysRange]) -> Option<Ram> {
    let size = blob_size(blob)? as u64;
    let mut mapped = RangeList::EMPTY;
    add_memory(blob, &mut mapped)?;
    remove_memreserve(blob, &mut mapped)?;
    remove_reserved(blob, true, &mut mapped)?;
    for &device in devices {
        mapped.remove(device)?;
    }
    let mut free = mapped;
    remove_reserved(blob, false, &mut free)?;
    free.remove(PhysRange {
        start: blob_at,
        end: blob_at.checked_add(size)?,
    })?;
    Some(Ram {
        mapped: mapped.page_aligned(),
        free: free.page_aligned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PI5: &[u8] = include_bytes!("../../tests/fixtures/fdt/pi5-16g.dtb");
    const QEMU: &[u8] = include_bytes!("../../tests/fixtures/fdt/qemu-raspi5b.dtb");
    const RESERVED: &[u8] = include_bytes!("../../tests/fixtures/fdt/reserved.dtb");
    const GIB: u64 = 1 << 30;

    /// Where the tests say the firmware put the tree: inside every fixture's RAM.
    const BLOB_AT: u64 = 0x10_0000 + 0x8_0000;

    fn pairs(list: &RangeList) -> Vec<(u64, u64)> {
        list.as_slice().iter().map(|r| (r.start, r.end)).collect()
    }

    /// The ranges to map.
    fn spans(blob: &[u8], devices: &[PhysRange]) -> Vec<(u64, u64)> {
        pairs(&usable_ram(blob, BLOB_AT, devices).unwrap().mapped)
    }

    fn range(start: u64, end: u64) -> PhysRange {
        PhysRange { start, end }
    }

    #[test]
    fn the_pi5_keeps_secure_firmware_and_videocore_memory_out() {
        assert_eq!(
            spans(PI5, &[range(0x10 * GIB, 0x11 * GIB)]),
            [(0x8_0000, 0x3FC0_0000), (GIB, 4 * GIB), (4 * GIB, 16 * GIB)]
        );
    }

    #[test]
    fn a_device_window_inside_ram_is_taken_out() {
        let xhci = range(0x1_00C0_0000, 0x1_00E0_0000);
        let found = spans(PI5, &[xhci]);
        assert!(found.contains(&(4 * GIB, 0x1_00C0_0000)), "{found:x?}");
        assert!(found.contains(&(0x1_00E0_0000, 16 * GIB)), "{found:x?}");
    }

    #[test]
    fn qemu_ram_ends_where_videocore_ram_begins() {
        let windows = [
            range(0x3C00_0000, 0x4000_0000),
            range(0x7C00_0000, 0x7E00_0000),
        ];
        assert_eq!(spans(QEMU, &windows), [(0x8_0000, 0x3C00_0000)]);
    }

    #[test]
    fn memreserve_and_no_map_are_not_mapped_and_other_reservations_are() {
        assert_eq!(
            spans(RESERVED, &[]),
            [
                (0, 0x10_0000),
                (0x10_2000, 0x20_0000),
                (0x20_1000, 0x40_0000),
            ]
        );
    }

    #[test]
    fn a_mapped_reservation_and_the_tree_itself_are_never_allocated() {
        let ram = usable_ram(RESERVED, BLOB_AT, &[]).unwrap();
        let blob_end = (BLOB_AT + RESERVED.len() as u64).next_multiple_of(PAGE_SIZE);
        assert_eq!(
            pairs(&ram.free),
            [
                (0, 0x10_0000),
                (0x10_2000, BLOB_AT),
                (blob_end, 0x20_0000),
                (0x20_1000, 0x30_0000),
                (0x30_1000, 0x40_0000),
            ]
        );
    }

    #[test]
    fn something_that_is_not_a_device_tree_is_refused() {
        assert!(usable_ram(&[0; 64], 0, &[]).is_none());
        assert!(usable_ram(&QEMU[..48], 0, &[]).is_none());
        assert_eq!(blob_size(QEMU), Some(QEMU.len()));
    }
}
