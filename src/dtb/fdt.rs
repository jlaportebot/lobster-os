//! Pure, bounds-checked Flattened Device Tree (FDT) parser over `&[u8]`.
//!
//! No allocation, no globals, no `unsafe`. Supports header validation, tree
//! walking with `#address-cells` / `#size-cells`, bus `ranges` address
//! translation, `compatible` string-list matching, `status` filtering,
//! `reg` and `interrupts` parsing, `/memory`, `/cpus`, and `/chosen`.

pub const FDT_MAGIC: u32 = 0xD00D_FEED;
pub const FDT_HEADER_SIZE: usize = 40;
pub const MAX_DEPTH: usize = 8;
pub const MAX_RANGES_PER_NODE: usize = 4;
pub const MAX_MEMORY_RANGES: usize = 16;
pub const MAX_REG_RANGES: usize = 8;

const FDT_BEGIN_NODE: u32 = 0x0000_0001;
const FDT_END_NODE: u32 = 0x0000_0002;
const FDT_PROP: u32 = 0x0000_0003;
const FDT_NOP: u32 = 0x0000_0004;
const FDT_END: u32 = 0x0000_0009;

const DEFAULT_ADDR_CELLS: u32 = 2;
const DEFAULT_SIZE_CELLS: u32 = 1;
const CELL_BYTES: usize = 4;

/// Errors returned when validating an FDT blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FdtError {
    /// Header magic does not equal `0xD00DFEED`.
    BadMagic,
    /// Slice is shorter than the header or declared `totalsize`.
    Truncated,
    /// Structure or strings block extends past `totalsize`.
    InvalidOffset,
    /// Required 4-byte alignment is violated.
    BadAlignment,
}

/// A single bus `ranges` translation entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RangeEntry {
    pub child_addr: u64,
    pub parent_addr: u64,
    pub len: u64,
}

/// A physical `(base, size)` address range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PhysReg {
    pub base: u64,
    pub size: u64,
}

/// Read-only view of a validated FDT blob.
#[derive(Clone, Copy)]
pub struct Fdt<'a> {
    data: &'a [u8],
    struct_slice: &'a [u8],
    strings_slice: &'a [u8],
    totalsize: usize,
    off_mem_rsvmap: usize,
}

impl<'a> Fdt<'a> {
    /// Validate header fields and construct a bounds-checked `Fdt` view.
    pub fn parse(data: &'a [u8]) -> Result<Self, FdtError> {
        if data.len() < FDT_HEADER_SIZE {
            return Err(FdtError::Truncated);
        }
        if read_be_u32(data, 0)? != FDT_MAGIC {
            return Err(FdtError::BadMagic);
        }
        let totalsize = read_be_u32(data, 4)? as usize;
        let off_struct = read_be_u32(data, 8)? as usize;
        let off_strings = read_be_u32(data, 12)? as usize;
        let off_rsvmap = read_be_u32(data, 16)? as usize;
        let size_strings = read_be_u32(data, 32)? as usize;
        let size_struct = read_be_u32(data, 36)? as usize;

        if totalsize < FDT_HEADER_SIZE || totalsize > data.len() {
            return Err(FdtError::Truncated);
        }
        if (off_struct & 3) != 0 {
            return Err(FdtError::BadAlignment);
        }
        let struct_end = off_struct
            .checked_add(size_struct)
            .ok_or(FdtError::InvalidOffset)?;
        let strings_end = off_strings
            .checked_add(size_strings)
            .ok_or(FdtError::InvalidOffset)?;
        if struct_end > totalsize || strings_end > totalsize || off_rsvmap > totalsize {
            return Err(FdtError::InvalidOffset);
        }
        let struct_slice = data
            .get(off_struct..struct_end)
            .ok_or(FdtError::InvalidOffset)?;
        let strings_slice = data
            .get(off_strings..strings_end)
            .ok_or(FdtError::InvalidOffset)?;
        Ok(Self {
            data,
            struct_slice,
            strings_slice,
            totalsize,
            off_mem_rsvmap: off_rsvmap,
        })
    }

    /// Total declared blob size in bytes.
    #[must_use]
    pub fn totalsize(&self) -> usize {
        self.totalsize
    }

    /// Raw bytes covering `0..totalsize`.
    #[must_use]
    pub fn as_bytes(&self) -> &'a [u8] {
        &self.data[..self.totalsize]
    }

    /// Offset of the memory reservation map block.
    #[must_use]
    pub fn mem_rsvmap_offset(&self) -> usize {
        self.off_mem_rsvmap
    }

    /// Walk all nodes in the structure block, invoking `f` with a snapshot
    /// of each node's properties and ancestor bus translation state.
    pub fn for_each_node<F>(&self, mut f: F)
    where
        F: FnMut(&NodeView<'a>),
    {
        let mut cursor = TreeCursor::new(self.struct_slice, self.strings_slice);
        while let Some(node) = cursor.next_node() {
            f(&node);
        }
    }

    /// Collect up to `MAX_MEMORY_RANGES` entries from `/memory` nodes.
    #[must_use]
    pub fn memory_ranges(&self) -> ([PhysReg; MAX_MEMORY_RANGES], usize) {
        let mut out = [PhysReg::default(); MAX_MEMORY_RANGES];
        let mut count = 0usize;
        self.for_each_node(|node| {
            if !node.is_memory_node() || node.is_disabled() {
                return;
            }
            let (regs, n) = node.reg_ranges();
            for item in regs.iter().take(n) {
                if count < MAX_MEMORY_RANGES && item.size > 0 {
                    out[count] = *item;
                    count += 1;
                }
            }
        });
        (out, count)
    }

    /// Total RAM size summed across all `/memory` ranges (or largest rsvmap fallback).
    #[must_use]
    pub fn total_memory_size(&self) -> u64 {
        let (ranges, count) = self.memory_ranges();
        let sum: u64 = ranges
            .iter()
            .take(count)
            .map(|r| r.size)
            .fold(0u64, u64::saturating_add);
        if sum > 0 {
            return sum;
        }
        self.rsvmap_fallback_size()
    }

    fn rsvmap_fallback_size(&self) -> u64 {
        let mut off = self.off_mem_rsvmap;
        let mut max_size = 0u64;
        while let Some(end) = off.checked_add(16) {
            if end > self.totalsize {
                break;
            }
            let addr = read_be_u64(self.data, off).unwrap_or(0);
            let size = read_be_u64(self.data, off + 8).unwrap_or(0);
            if addr == 0 && size == 0 {
                break;
            }
            if addr == 0 && size > max_size {
                max_size = size;
            }
            off = end;
        }
        max_size
    }

    /// Count enabled `/cpus/cpu@*` nodes.
    #[must_use]
    pub fn cpu_count(&self) -> u32 {
        let mut count = 0u32;
        self.for_each_node(|node| {
            if node.parent_name() == "cpus"
                && node.name.starts_with("cpu")
                && !node.is_disabled()
                && node.raw_reg.is_some()
            {
                count += 1;
            }
        });
        count
    }

    /// Return root `model` string if present.
    #[must_use]
    pub fn root_model(&self) -> Option<&'a str> {
        let mut model = None;
        self.for_each_node(|node| {
            if node.depth == 0 {
                model = node.model;
            }
        });
        model
    }

    /// Check whether the root node's `compatible` list contains `target`.
    #[must_use]
    pub fn root_compatible_matches(&self, target: &str) -> bool {
        let mut matched = false;
        self.for_each_node(|node| {
            if node.depth == 0 && node.compatible_matches(target) {
                matched = true;
            }
        });
        matched
    }

    /// Return `/chosen/bootargs` string if present.
    #[must_use]
    pub fn chosen_bootargs(&self) -> Option<&'a str> {
        let mut out = None;
        self.for_each_node(|node| {
            if node.depth == 1 && node.name == "chosen" {
                out = node.bootargs;
            }
        });
        out
    }

    /// Return `/chosen/stdout-path` string if present.
    #[must_use]
    pub fn chosen_stdout_path(&self) -> Option<&'a str> {
        let mut out = None;
        self.for_each_node(|node| {
            if node.depth == 1 && node.name == "chosen" {
                out = node.stdout_path;
            }
        });
        out
    }

    /// Return root `serial-number` (8-byte BE integer) if present.
    #[must_use]
    pub fn serial_number(&self) -> Option<u64> {
        let mut out = None;
        self.for_each_node(|node| {
            if node.depth == 0 {
                out = node.serial_number;
            }
        });
        out
    }

    /// Return root `revision` (4-byte BE integer) if present.
    #[must_use]
    pub fn board_revision(&self) -> Option<u32> {
        let mut out = None;
        self.for_each_node(|node| {
            if node.depth == 0 {
                out = node.board_revision;
            }
        });
        out
    }

    /// Find the first enabled node whose `compatible` list matches `target`.
    #[must_use]
    pub fn find_compatible(&self, target: &str) -> Option<NodeView<'a>> {
        let mut found = None;
        self.for_each_node(|node| {
            if found.is_none() && !node.is_disabled() && node.compatible_matches(target) {
                found = Some(*node);
            }
        });
        found
    }

    /// Iterate all enabled nodes whose `compatible` list matches `target`.
    pub fn for_each_compatible<F>(&self, target: &str, mut f: F)
    where
        F: FnMut(&NodeView<'a>),
    {
        self.for_each_node(|node| {
            if !node.is_disabled() && node.compatible_matches(target) {
                f(node);
            }
        });
    }
}

/// Snapshot of a node's commonly needed properties and bus translation context.
#[derive(Clone, Copy)]
pub struct NodeView<'a> {
    pub name: &'a str,
    pub depth: usize,
    pub parent: &'a str,
    pub compatible: Option<&'a [u8]>,
    pub status: Option<&'a str>,
    pub model: Option<&'a str>,
    pub bootargs: Option<&'a str>,
    pub stdout_path: Option<&'a str>,
    pub raw_reg: Option<&'a [u8]>,
    pub raw_interrupts: Option<&'a [u8]>,
    pub serial_number: Option<u64>,
    pub board_revision: Option<u32>,
    parent_addr_cells: u32,
    parent_size_cells: u32,
    bus_stack: [BusLevel; MAX_DEPTH],
}

#[derive(Clone, Copy, Default)]
struct BusLevel {
    addr_cells: u32,
    size_cells: u32,
    ranges: [RangeEntry; MAX_RANGES_PER_NODE],
    range_count: usize,
}

impl<'a> NodeView<'a> {
    /// Parent node name (empty for root).
    #[must_use]
    pub fn parent_name(&self) -> &'a str {
        self.parent
    }

    /// True if `status` is explicitly `"disabled"`.
    #[must_use]
    pub fn is_disabled(&self) -> bool {
        matches!(self.status, Some("disabled"))
    }

    /// True if this is a `/memory` or `/memory@...` node at depth 1.
    #[must_use]
    pub fn is_memory_node(&self) -> bool {
        self.depth == 1 && (self.name == "memory" || self.name.starts_with("memory@"))
    }

    /// Check whether `target` appears in this node's NUL-separated `compatible` list.
    #[must_use]
    pub fn compatible_matches(&self, target: &str) -> bool {
        let Some(bytes) = self.compatible else {
            return false;
        };
        let target_bytes = target.as_bytes();
        bytes
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .any(|s| s == target_bytes)
    }

    /// Parse `reg` entries and translate each base address through ancestor `ranges`.
    #[must_use]
    pub fn reg_ranges(&self) -> ([PhysReg; MAX_REG_RANGES], usize) {
        let mut out = [PhysReg::default(); MAX_REG_RANGES];
        let Some(raw) = self.raw_reg else {
            return (out, 0);
        };
        let ac = self.parent_addr_cells as usize;
        let sc = self.parent_size_cells as usize;
        let entry_bytes = (ac.saturating_add(sc)).saturating_mul(CELL_BYTES);
        if entry_bytes == 0 {
            return (out, 0);
        }
        let mut off = 0usize;
        let mut count = 0usize;
        while count < MAX_REG_RANGES && off.saturating_add(entry_bytes) <= raw.len() {
            let child_base = read_cells(raw, off, ac);
            let size = read_cells(raw, off + ac * CELL_BYTES, sc);
            let base = self.translate_addr(child_base);
            out[count] = PhysReg { base, size };
            count += 1;
            off += entry_bytes;
        }
        (out, count)
    }

    /// Convenience: return the first translated `(base, size)` pair from `reg`.
    #[must_use]
    pub fn first_reg(&self) -> Option<PhysReg> {
        let (regs, count) = self.reg_ranges();
        if count > 0 {
            Some(regs[0])
        } else {
            None
        }
    }

    /// Translate a child bus address up through all ancestor `ranges` tables.
    #[must_use]
    pub fn translate_addr(&self, mut addr: u64) -> u64 {
        let mut level = self.depth.min(MAX_DEPTH);
        while level > 0 {
            level -= 1;
            let bus = &self.bus_stack[level];
            for entry in bus.ranges.iter().take(bus.range_count) {
                let end = entry.child_addr.saturating_add(entry.len);
                if addr >= entry.child_addr && addr < end {
                    addr = entry.parent_addr.saturating_add(addr - entry.child_addr);
                    break;
                }
            }
        }
        addr
    }

    /// Return the raw `interrupts` property bytes if present.
    #[must_use]
    pub fn raw_interrupts(&self) -> Option<&'a [u8]> {
        self.raw_interrupts
    }

    /// Read the `idx`-th big-endian 32-bit cell from `interrupts`.
    #[must_use]
    pub fn interrupt_cell(&self, idx: usize) -> Option<u32> {
        let raw = self.raw_interrupts?;
        let off = idx.checked_mul(CELL_BYTES)?;
        read_be_u32(raw, off).ok()
    }
}

struct TreeCursor<'a> {
    struct_slice: &'a [u8],
    strings_slice: &'a [u8],
    off: usize,
    depth: usize,
    names: [&'a str; MAX_DEPTH],
    bus: [BusLevel; MAX_DEPTH],
}

impl<'a> TreeCursor<'a> {
    fn new(struct_slice: &'a [u8], strings_slice: &'a [u8]) -> Self {
        let mut bus = [BusLevel::default(); MAX_DEPTH];
        bus[0].addr_cells = DEFAULT_ADDR_CELLS;
        bus[0].size_cells = DEFAULT_SIZE_CELLS;
        Self {
            struct_slice,
            strings_slice,
            off: 0,
            depth: 0,
            names: [""; MAX_DEPTH],
            bus,
        }
    }

    fn next_node(&mut self) -> Option<NodeView<'a>> {
        while let Ok(token) = read_be_u32(self.struct_slice, self.off) {
            self.off = self.off.saturating_add(CELL_BYTES);
            match token {
                FDT_BEGIN_NODE => return self.read_begin_node(),
                FDT_END_NODE => {
                    self.depth = self.depth.saturating_sub(1);
                }
                FDT_NOP => {}
                FDT_END => return None,
                FDT_PROP => self.skip_prop(),
                _ => return None,
            }
        }
        None
    }

    fn read_begin_node(&mut self) -> Option<NodeView<'a>> {
        let name = read_cstr(self.struct_slice, self.off)?;
        self.off = self.off.saturating_add(align4(name.len() + 1));

        let d = self.depth;
        let parent = if d > 0 && d - 1 < MAX_DEPTH {
            self.names[d - 1]
        } else {
            ""
        };
        let (pac, psc) = if d > 0 && d - 1 < MAX_DEPTH {
            (self.bus[d - 1].addr_cells, self.bus[d - 1].size_cells)
        } else {
            (DEFAULT_ADDR_CELLS, DEFAULT_SIZE_CELLS)
        };
        if d < MAX_DEPTH {
            self.names[d] = name;
            self.bus[d] = BusLevel {
                addr_cells: DEFAULT_ADDR_CELLS,
                size_cells: DEFAULT_SIZE_CELLS,
                ranges: [RangeEntry::default(); MAX_RANGES_PER_NODE],
                range_count: 0,
            };
        }
        let mut node = NodeView {
            name,
            depth: d,
            parent,
            compatible: None,
            status: None,
            model: None,
            bootargs: None,
            stdout_path: None,
            raw_reg: None,
            raw_interrupts: None,
            serial_number: None,
            board_revision: None,
            parent_addr_cells: pac,
            parent_size_cells: psc,
            bus_stack: self.bus,
        };
        self.read_node_props(&mut node);
        if d < MAX_DEPTH {
            node.bus_stack[d] = self.bus[d];
        }
        self.depth = self.depth.saturating_add(1);
        Some(node)
    }

    fn read_node_props(&mut self, node: &mut NodeView<'a>) {
        while let Ok(token) = read_be_u32(self.struct_slice, self.off) {
            if token == FDT_NOP {
                self.off = self.off.saturating_add(CELL_BYTES);
                continue;
            }
            if token != FDT_PROP {
                break;
            }
            self.off = self.off.saturating_add(CELL_BYTES);
            let Some((prop_name, prop_val)) = self.read_prop() else {
                break;
            };
            self.apply_prop(node, prop_name, prop_val);
        }
    }

    fn apply_prop(&mut self, node: &mut NodeView<'a>, prop_name: &'a str, val: &'a [u8]) {
        match prop_name {
            "compatible" => node.compatible = Some(val),
            "status" => node.status = bytes_to_cstr(val),
            "model" => node.model = bytes_to_cstr(val),
            "bootargs" => node.bootargs = bytes_to_cstr(val),
            "stdout-path" => node.stdout_path = bytes_to_cstr(val),
            "reg" => node.raw_reg = Some(val),
            "interrupts" => node.raw_interrupts = Some(val),
            "serial-number" if val.len() == 8 => node.serial_number = read_be_u64(val, 0).ok(),
            "revision" if val.len() == 4 => node.board_revision = read_be_u32(val, 0).ok(),
            "#address-cells" if val.len() == 4 && node.depth < MAX_DEPTH => {
                if let Ok(v) = read_be_u32(val, 0) {
                    self.bus[node.depth].addr_cells = v;
                }
            }
            "#size-cells" if val.len() == 4 && node.depth < MAX_DEPTH => {
                if let Ok(v) = read_be_u32(val, 0) {
                    self.bus[node.depth].size_cells = v;
                }
            }
            "ranges" if node.depth < MAX_DEPTH => {
                let cac = self.bus[node.depth].addr_cells as usize;
                let csc = self.bus[node.depth].size_cells as usize;
                let pac = node.parent_addr_cells as usize;
                parse_ranges_into(&mut self.bus[node.depth], val, cac, pac, csc);
            }
            _ => {}
        }
    }

    fn read_prop(&mut self) -> Option<(&'a str, &'a [u8])> {
        let len = read_be_u32(self.struct_slice, self.off).ok()? as usize;
        let name_off = read_be_u32(self.struct_slice, self.off.checked_add(4)?).ok()? as usize;
        let data_start = self.off.checked_add(8)?;
        let data_end = data_start.checked_add(len)?;
        let val = self.struct_slice.get(data_start..data_end)?;
        let prop_name = read_cstr(self.strings_slice, name_off)?;
        self.off = data_start.saturating_add(align4(len));
        Some((prop_name, val))
    }

    fn skip_prop(&mut self) {
        let _ = self.read_prop();
    }
}

fn parse_ranges_into(bus: &mut BusLevel, val: &[u8], cac: usize, pac: usize, csc: usize) {
    let entry_bytes = cac
        .saturating_add(pac)
        .saturating_add(csc)
        .saturating_mul(CELL_BYTES);
    if entry_bytes == 0 {
        return;
    }
    let mut off = 0usize;
    let mut count = 0usize;
    while count < MAX_RANGES_PER_NODE && off.saturating_add(entry_bytes) <= val.len() {
        let child_addr = read_cells(val, off, cac);
        let parent_addr = read_cells(val, off + cac * CELL_BYTES, pac);
        let len = read_cells(val, off + (cac + pac) * CELL_BYTES, csc);
        bus.ranges[count] = RangeEntry {
            child_addr,
            parent_addr,
            len,
        };
        count += 1;
        off += entry_bytes;
    }
    bus.range_count = count;
}

fn read_be_u32(buf: &[u8], off: usize) -> Result<u32, FdtError> {
    let end = off.checked_add(4).ok_or(FdtError::Truncated)?;
    let slice = buf.get(off..end).ok_or(FdtError::Truncated)?;
    Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_be_u64(buf: &[u8], off: usize) -> Result<u64, FdtError> {
    let hi = read_be_u32(buf, off)? as u64;
    let lo = read_be_u32(buf, off.checked_add(4).ok_or(FdtError::Truncated)?)? as u64;
    Ok((hi << 32) | lo)
}

fn read_cells(buf: &[u8], off: usize, cells: usize) -> u64 {
    let mut acc = 0u64;
    for i in 0..cells {
        let cell = read_be_u32(buf, off + i * CELL_BYTES).unwrap_or(0);
        acc = (acc << 32) | (cell as u64);
    }
    acc
}

fn read_cstr(buf: &[u8], off: usize) -> Option<&str> {
    let tail = buf.get(off..)?;
    bytes_to_cstr(tail)
}

fn bytes_to_cstr(bytes: &[u8]) -> Option<&str> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..end]).ok()
}

fn align4(n: usize) -> usize {
    (n + 3) & !3
}
