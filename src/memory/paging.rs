//! 4 KiB-granule, 4-level translation tables.
//!
//! The walk, map and free logic works through [`TableMem`], so it runs on the
//! real tables in the kernel and on a model in host tests. Table addresses are
//! physical.

/// Entries in one translation table.
pub const ENTRIES: usize = 512;
/// Descriptor type bits.
pub const TYPE_MASK: u64 = 0b11;
/// A valid table descriptor (L0-L2) or page descriptor (L3).
pub const TABLE: u64 = 0b11;
/// A valid block descriptor (L1, L2).
pub const BLOCK: u64 = 0b01;
/// Output-address mask of a descriptor.
pub const OUT_MASK: u64 = 0x0000_FFFF_FFFF_F000;
/// Bytes mapped by one L2 block.
pub const BLOCK_2M: u64 = 0x20_0000;
/// The leaf level.
const LEAF_LEVEL: u32 = 3;
/// The level at which 2 MiB blocks sit.
const BLOCK_2M_LEVEL: u32 = 2;

/// Where translation tables live.
pub trait TableMem {
    /// Entry `idx` of the table at physical address `table`.
    fn entry(&self, table: u64, idx: usize) -> u64;
    /// Store entry `idx` of the table at `table`.
    fn set_entry(&mut self, table: u64, idx: usize, value: u64);
    /// A zeroed table page, or None when out of memory.
    fn alloc_table(&mut self) -> Option<u64>;
    /// Return a table page.
    fn free_table(&mut self, table: u64);
    /// Change an entry the MMU may be using. Live tables need break before make.
    fn replace_live_entry(&mut self, table: u64, idx: usize, value: u64) {
        self.set_entry(table, idx, value);
    }
}

/// Bytes covered by one entry at `level`.
#[must_use]
pub const fn level_size(level: u32) -> u64 {
    1 << (39 - 9 * level)
}

/// Index of `va` in its table at `level`.
fn index(va: u64, level: u32) -> usize {
    (va / level_size(level)) as usize % ENTRIES
}

/// The table under entry `idx`, creating it, or splitting the block found
/// there into 512 entries that map the same memory with the same attributes.
fn descend<M: TableMem>(mem: &mut M, table: u64, idx: usize, level: u32) -> Option<u64> {
    let entry = mem.entry(table, idx);
    if entry & TYPE_MASK == TABLE {
        return Some(entry & OUT_MASK);
    }
    let next = mem.alloc_table()?;
    if entry & TYPE_MASK == BLOCK {
        let child_size = level_size(level + 1);
        let kind = if level + 1 == LEAF_LEVEL {
            TABLE
        } else {
            BLOCK
        };
        for i in 0..ENTRIES {
            let attrs = entry & !(OUT_MASK | TYPE_MASK);
            let out = (entry & OUT_MASK) + i as u64 * child_size;
            mem.set_entry(next, i, out | attrs | kind);
        }
        mem.replace_live_entry(table, idx, next | TABLE);
    } else {
        mem.set_entry(table, idx, next | TABLE);
    }
    Some(next)
}

/// Put `value` at `va` in the table of `level`, building the path to it.
fn set_at<M: TableMem>(mem: &mut M, root: u64, va: u64, value: u64, level: u32) -> Option<()> {
    let mut table = root;
    for upper in 0..level {
        table = descend(mem, table, index(va, upper), upper)?;
    }
    let idx = index(va, level);
    if mem.entry(table, idx) & TYPE_MASK == 0 {
        mem.set_entry(table, idx, value);
    } else {
        mem.replace_live_entry(table, idx, value);
    }
    Some(())
}

/// Write the L3 descriptor for `va`. `descriptor` 0 leaves the page unmapped.
pub fn set_page<M: TableMem>(mem: &mut M, root: u64, va: u64, descriptor: u64) -> Option<()> {
    set_at(mem, root, va, descriptor, LEAF_LEVEL)
}

/// Map the 2 MiB block at `va` to `pa` with the attribute bits `attrs`.
pub fn map_block<M: TableMem>(mem: &mut M, root: u64, va: u64, pa: u64, attrs: u64) -> Option<()> {
    let value = (pa & OUT_MASK) | (attrs & !TYPE_MASK) | BLOCK;
    set_at(mem, root, va, value, BLOCK_2M_LEVEL)
}

/// The leaf descriptor that translates `va` and the level it was found at.
#[must_use]
pub fn lookup<M: TableMem>(mem: &M, root: u64, va: u64) -> Option<(u64, u32)> {
    let mut table = root;
    for level in 0..=LEAF_LEVEL {
        let entry = mem.entry(table, index(va, level));
        if entry & 1 == 0 {
            return None;
        }
        if level == LEAF_LEVEL || entry & TYPE_MASK == BLOCK {
            return Some((entry, level));
        }
        table = entry & OUT_MASK;
    }
    None
}

/// Call `f(va, descriptor, level)` for every valid leaf under `root`, in
/// address order. `va` counts from the start of the root's half; `f`'s return
/// value replaces the descriptor when it differs.
pub fn update_leaves<M: TableMem>(mem: &mut M, root: u64, f: &mut dyn FnMut(u64, u64, u32) -> u64) {
    update_table(mem, root, 0, 0, f);
}

/// [`update_leaves`] for one table that starts at `base`.
fn update_table<M: TableMem>(
    mem: &mut M,
    table: u64,
    level: u32,
    base: u64,
    f: &mut dyn FnMut(u64, u64, u32) -> u64,
) {
    for i in 0..ENTRIES {
        let entry = mem.entry(table, i);
        let va = base + i as u64 * level_size(level);
        if entry & 1 == 0 {
            continue;
        }
        if level < LEAF_LEVEL && entry & TYPE_MASK == TABLE {
            update_table(mem, entry & OUT_MASK, level + 1, va, f);
            continue;
        }
        let updated = f(va, entry, level);
        if updated != entry {
            mem.set_entry(table, i, updated);
        }
    }
}

/// Free every table of the tree under `root`, the root included, after
/// handing each valid leaf descriptor to `free_leaf`.
pub fn free_tree<M: TableMem>(mem: &mut M, root: u64, free_leaf: &mut dyn FnMut(u64)) {
    free_below(mem, root, 0, free_leaf);
}

/// [`free_tree`] for one table at `level`.
fn free_below<M: TableMem>(mem: &mut M, table: u64, level: u32, free_leaf: &mut dyn FnMut(u64)) {
    for i in 0..ENTRIES {
        let entry = mem.entry(table, i);
        if entry & 1 == 0 {
            continue;
        }
        if level < LEAF_LEVEL && entry & TYPE_MASK == TABLE {
            free_below(mem, entry & OUT_MASK, level + 1, free_leaf);
        } else {
            free_leaf(entry);
        }
    }
    mem.free_table(table);
}

#[cfg(test)]
pub(crate) mod model {
    use super::{TableMem, ENTRIES};
    use std::collections::HashMap;

    /// Tables in host memory; `limit` bounds how many can ever be taken.
    pub(crate) struct Model {
        pub tables: HashMap<u64, Vec<u64>>,
        next: u64,
        pub limit: usize,
    }

    impl Model {
        pub(crate) fn new() -> Self {
            Self {
                tables: HashMap::new(),
                next: 0,
                limit: usize::MAX,
            }
        }

        /// A fresh root table.
        pub(crate) fn root(&mut self) -> u64 {
            self.alloc_table().unwrap()
        }
    }

    impl TableMem for Model {
        fn entry(&self, table: u64, idx: usize) -> u64 {
            self.tables[&table][idx]
        }
        fn set_entry(&mut self, table: u64, idx: usize, value: u64) {
            self.tables.get_mut(&table).unwrap()[idx] = value;
        }
        fn alloc_table(&mut self) -> Option<u64> {
            if self.limit == 0 {
                return None;
            }
            self.limit -= 1;
            self.next += 0x1000;
            self.tables.insert(self.next, vec![0; ENTRIES]);
            Some(self.next)
        }
        fn free_table(&mut self, table: u64) {
            assert!(self.tables.remove(&table).is_some(), "double free");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::model::Model;
    use super::*;

    const PAGE_ATTRS: u64 = (1 << 10) | TABLE;

    #[test]
    fn page_at_0x400000_and_near_the_top_of_the_window_translate() {
        let mut m = Model::new();
        let root = m.root();
        for va in [0x40_0000, 0x7FFF_FFFF_E000] {
            set_page(&mut m, root, va, 0x9000 | PAGE_ATTRS).unwrap();
            assert_eq!(lookup(&m, root, va), Some((0x9000 | PAGE_ATTRS, 3)));
        }
        assert_eq!(lookup(&m, root, 0x40_1000), None);
    }

    #[test]
    fn free_returns_every_table_and_hands_out_every_leaf() {
        let mut m = Model::new();
        let root = m.root();
        set_page(&mut m, root, 0x40_0000, 0x1000 | PAGE_ATTRS).unwrap();
        set_page(&mut m, root, 0x7FFF_FFFF_E000, 0x2000 | PAGE_ATTRS).unwrap();
        let mut leaves = Vec::new();
        free_tree(&mut m, root, &mut |e| leaves.push(e & OUT_MASK));
        assert_eq!(leaves, vec![0x1000, 0x2000]);
        assert!(m.tables.is_empty());
    }

    #[test]
    fn splitting_a_block_keeps_every_attribute_of_the_other_pages() {
        let mut m = Model::new();
        let root = m.root();
        let attrs = (1 << 54) | (1 << 53) | (1 << 10);
        map_block(&mut m, root, BLOCK_2M, BLOCK_2M, attrs).unwrap();
        set_page(&mut m, root, BLOCK_2M, 0).unwrap();
        assert_eq!(lookup(&m, root, BLOCK_2M), None);
        let neighbour = BLOCK_2M + 0x1000;
        assert_eq!(
            lookup(&m, root, neighbour),
            Some((neighbour | attrs | TABLE, 3))
        );
    }

    #[test]
    fn update_leaves_reports_addresses_and_rewrites_descriptors() {
        let mut m = Model::new();
        let root = m.root();
        set_page(&mut m, root, 0x40_0000, 0x1000 | PAGE_ATTRS).unwrap();
        let mut seen = Vec::new();
        update_leaves(&mut m, root, &mut |va, e, _| {
            seen.push(va);
            e | (1 << 55)
        });
        assert_eq!(seen, vec![0x40_0000]);
        assert_ne!(lookup(&m, root, 0x40_0000).unwrap().0 & (1 << 55), 0);
    }

    #[test]
    fn running_out_of_tables_is_reported() {
        let mut m = Model::new();
        let root = m.root();
        m.limit = 1;
        assert_eq!(set_page(&mut m, root, 0x40_0000, PAGE_ATTRS), None);
    }
}
