//! Directories: decoding entry sets and editing directory blocks.
//!
//! All edits are whole 512-byte block images. An entry set of up to 16 slots
//! is kept inside one block, so creating or deleting it is a single write.

use super::dir::{self, DirEntryView, PreparedEntry, DIR_ENTRY_SIZE};
use super::disk::{Block, BLOCK};
use super::names::{fold, short_display_case, validate};
use super::{FatError, FatVolume};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Slots in one block.
pub(super) const SLOTS_PER_BLOCK: usize = BLOCK / DIR_ENTRY_SIZE;
/// Entries a FAT directory may hold.
const MAX_DIR_ENTRIES: usize = 65536;
/// Long-name slots a 255 character name needs.
const MAX_LFN_SLOTS: usize = 20;
/// First name byte of a deleted slot.
const DELETED: u8 = 0xE5;
/// First name byte of the slot that ends a directory.
const END: u8 = 0;
const OFF_ATTR: usize = 11;
/// Offset of the short-name checksum in a long-name slot.
const OFF_LFN_CHECKSUM: usize = 13;
const ATTR_VOLUME: u8 = 0x08;
const ATTR_LFN: u8 = 0x0F;
const ATTR_MASK: u8 = 0x3F;
/// Sequence bit of the first long-name slot on disk.
const LFN_FIRST: u8 = 0x40;

/// Position of one 32-byte slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Slot {
    pub(super) block: u64,
    pub(super) index: usize,
}

/// A live entry found in a directory.
#[derive(Clone)]
pub(super) struct Found {
    pub(super) entry: DirEntryView,
    pub(super) name: String,
    /// The long-name slots, then the short entry's slot.
    pub(super) slots: Vec<Slot>,
}

impl Found {
    /// Where the short entry is.
    pub(super) fn slot(&self) -> Slot {
        self.slots[self.slots.len() - 1]
    }
}

/// The entry called `name`, or else the one with that 8.3 alias, ignoring case.
pub(super) fn find<'a>(entries: &'a [Found], name: &str) -> Option<&'a Found> {
    let folded = fold(name);
    let alias = |e: &&Found| fold(&safe_short(&e.entry)) == folded;
    entries
        .iter()
        .find(|e| fold(&e.name) == folded)
        .or_else(|| entries.iter().find(alias))
}

/// Collects entries slot by slot.
#[derive(Default)]
struct Scanner {
    found: Vec<Found>,
    long: Vec<(Slot, [u8; DIR_ENTRY_SIZE])>,
    /// Long-name slots that belong to no short entry.
    orphans: Vec<Slot>,
}

impl Scanner {
    /// Take one slot; `false` means the directory ends here.
    fn feed(&mut self, slot: Slot, raw: &[u8]) -> Result<bool, FatError> {
        match raw[0] {
            END => return Ok(false),
            DELETED => self.drop_long(),
            _ if raw[OFF_ATTR] & ATTR_MASK == ATTR_LFN => self.push_long(slot, raw),
            b'.' => self.drop_long(),
            _ if raw[OFF_ATTR] & ATTR_VOLUME != 0 => self.drop_long(),
            _ => self.push_entry(slot, raw)?,
        }
        Ok(true)
    }

    /// The buffered long-name slots turned out to have no short entry.
    fn drop_long(&mut self) {
        self.orphans.extend(self.long.drain(..).map(|(s, _)| s));
    }

    fn push_long(&mut self, slot: Slot, raw: &[u8]) {
        if raw[0] & LFN_FIRST != 0 {
            self.drop_long();
        }
        if self.long.len() >= MAX_LFN_SLOTS {
            self.orphans.push(self.long.remove(0).0);
        }
        let mut copy = [0u8; DIR_ENTRY_SIZE];
        copy.copy_from_slice(raw);
        self.long.push((slot, copy));
    }

    /// True when the buffered slots are a whole set, in order, of the short
    /// entry with this checksum. Anything else is an orphan.
    fn long_set_belongs(&self, checksum: u8) -> bool {
        let total = self.long.len();
        self.long.iter().enumerate().all(|(i, (_, raw))| {
            let first = if i == 0 { LFN_FIRST } else { 0 };
            raw[0] == first | (total - i) as u8 && raw[OFF_LFN_CHECKSUM] == checksum
        })
    }

    fn decode_long(&self, checksum: u8) -> Option<String> {
        let chunks: Vec<_> = self
            .long
            .iter()
            .filter_map(|(_, r)| dir::parse_lfn(r))
            .collect();
        match chunks.len() == self.long.len() {
            true => dir::decode_lfn(&chunks, checksum),
            false => None,
        }
    }

    fn push_entry(&mut self, slot: Slot, raw: &[u8]) -> Result<(), FatError> {
        let entry = dir::parse_entry(raw)?;
        let checksum = dir::lfn_checksum(&entry.name);
        if !self.long_set_belongs(checksum) {
            self.drop_long();
        }
        // A name we cannot show (bad UTF-16, an unknown slot type, path
        // separators) still belongs to the entry; the 8.3 name stands in.
        let long = self
            .decode_long(checksum)
            .filter(|name| validate(name).is_ok());
        let mut slots: Vec<Slot> = self.long.iter().map(|(s, _)| *s).collect();
        slots.push(slot);
        self.long.clear();
        let name = long.unwrap_or_else(|| safe_short(&entry));
        if !name.is_empty() {
            self.found
                .try_reserve(1)
                .map_err(|_| FatError::OutOfMemory)?;
            self.found.push(Found { entry, name, slots });
        }
        Ok(())
    }
}

/// The short name with characters a path cannot hold replaced.
fn safe_short(entry: &DirEntryView) -> String {
    short_display_case(&entry.name, entry.nt_reserved)
        .chars()
        .map(|c| if c == '/' || c.is_control() { '_' } else { c })
        .collect()
}

/// A run of free slots, as positions from the start of the directory.
struct Run {
    start: usize,
    /// First never-used slot, if one was seen up to the end of the run.
    end: Option<usize>,
}

/// Searches consecutive blocks for `want` free slots.
struct RunFinder {
    want: usize,
    start: usize,
    len: usize,
    end: Option<usize>,
}

impl RunFinder {
    fn new(want: usize) -> Self {
        RunFinder {
            want,
            start: 0,
            len: 0,
            end: None,
        }
    }

    /// Look at the block whose first slot is at position `base`.
    fn block(&mut self, base: usize, image: &Block) -> Option<Run> {
        let one_block = self.want <= SLOTS_PER_BLOCK;
        if one_block {
            self.len = 0;
        }
        for (index, raw) in image.chunks_exact(DIR_ENTRY_SIZE).enumerate() {
            if raw[0] == END {
                self.end.get_or_insert(base + index);
            }
            let free = self.end.is_some() || raw[0] == DELETED;
            // A set larger than a block starts on a block boundary.
            if !free || (self.len == 0 && !one_block && index != 0) {
                self.len = 0;
                continue;
            }
            if self.len == 0 {
                self.start = base + index;
            }
            self.len += 1;
            if self.len == self.want {
                return Some(Run {
                    start: self.start,
                    end: self.end,
                });
            }
        }
        None
    }
}

/// The new image of the block at position `base` when `set` goes into `run`.
fn compose(mut image: Block, base: usize, run: &Run, set: &[PreparedEntry]) -> Block {
    let stop = run.start + set.len();
    let used_end = run.end.is_some_and(|end| end < stop);
    for (index, slot) in image.chunks_exact_mut(DIR_ENTRY_SIZE).enumerate() {
        let at = base + index;
        if (run.start..stop).contains(&at) {
            slot.copy_from_slice(&set[at - run.start].bytes);
        } else if at < run.start && run.end.is_some_and(|end| at >= end) {
            // Never-used slots before the set would hide it.
            slot.fill(0);
            slot[0] = DELETED;
        } else if at >= stop && used_end {
            slot.fill(0);
        }
    }
    image
}

impl FatVolume<'_> {
    /// Cluster chain of the directory starting at `first`.
    fn dir_chain(&mut self, first: u32) -> Result<Vec<u32>, FatError> {
        if !self.geo.is_cluster(first) {
            return Err(FatError::Corrupt("directory cluster out of range"));
        }
        let limit = (MAX_DIR_ENTRIES * DIR_ENTRY_SIZE / self.geo.cluster_bytes()).max(1);
        self.chain(first, u32::try_from(limit).unwrap_or(u32::MAX))
    }

    fn dir_blocks(&mut self, first: u32) -> Result<Vec<u64>, FatError> {
        let mut blocks = Vec::new();
        for cluster in self.dir_chain(first)? {
            let start = self.geo.cluster_block(cluster);
            blocks.extend(start..start + self.geo.cluster_blocks());
        }
        Ok(blocks)
    }

    /// The current image of a directory block.
    pub(super) fn dir_block(&self, lba: u64) -> Result<Block, FatError> {
        if let Some(image) = self.staged.dir.get(&lba) {
            return Ok(**image);
        }
        let offset = lba - self.geo.data_start();
        let cluster = (offset / self.geo.cluster_blocks()) as u32 + super::fat::FIRST_DATA_CLUSTER;
        let Some(data) = self.staged.data.get(&cluster) else {
            return self.disk.read(lba);
        };
        let at = (offset % self.geo.cluster_blocks()) as usize * BLOCK;
        let mut image = [0u8; BLOCK];
        image.copy_from_slice(&data[at..at + BLOCK]);
        Ok(image)
    }

    /// Every live entry of the directory starting at `first`.
    pub(super) fn scan(&mut self, first: u32) -> Result<Vec<Found>, FatError> {
        Ok(self.scan_with_orphans(first)?.0)
    }

    /// The live entries, and the long-name slots that belong to none.
    pub(super) fn scan_with_orphans(
        &mut self,
        first: u32,
    ) -> Result<(Vec<Found>, Vec<Slot>), FatError> {
        let mut scanner = Scanner::default();
        'blocks: for block in self.dir_blocks(first)? {
            let image = self.dir_block(block)?;
            for (index, raw) in image.chunks_exact(DIR_ENTRY_SIZE).enumerate() {
                if !scanner.feed(Slot { block, index }, raw)? {
                    break 'blocks;
                }
            }
        }
        scanner.drop_long();
        Ok((scanner.found, scanner.orphans))
    }

    /// Stage `set` in free slots of the directory, growing it when needed.
    pub(super) fn insert_set(&mut self, dir: u32, set: &[PreparedEntry]) -> Result<(), FatError> {
        let mut blocks = self.dir_blocks(dir)?;
        let mut finder = RunFinder::new(set.len());
        let mut next = 0;
        loop {
            if next == blocks.len() {
                self.grow_dir(&mut blocks)?;
            }
            let image = self.dir_block(blocks[next])?;
            if let Some(run) = finder.block(next * SLOTS_PER_BLOCK, &image) {
                return self.write_run(&blocks, &run, set);
            }
            next += 1;
        }
    }

    /// Append one empty cluster to the directory whose blocks are `blocks`.
    fn grow_dir(&mut self, blocks: &mut Vec<u64>) -> Result<(), FatError> {
        let added = self.geo.cluster_blocks() as usize;
        if (blocks.len() + added) * SLOTS_PER_BLOCK > MAX_DIR_ENTRIES {
            return Err(FatError::NoSpace);
        }
        let last_block = blocks.last().ok_or(FatError::Corrupt("empty directory"))?;
        let offset = last_block - self.geo.data_start();
        let last = (offset / self.geo.cluster_blocks()) as u32 + super::fat::FIRST_DATA_CLUSTER;
        let new = self.alloc_cluster()?;
        let zeros = self.cluster_buffer(&[])?;
        self.staged.data.insert(new, Arc::new(zeros));
        self.staged.link(last, new);
        let start = self.geo.cluster_block(new);
        blocks.extend(start..start + self.geo.cluster_blocks());
        Ok(())
    }

    /// Stage the blocks of a run in ascending order, so the short entry that
    /// makes the file visible is written last.
    fn write_run(
        &mut self,
        blocks: &[u64],
        run: &Run,
        set: &[PreparedEntry],
    ) -> Result<(), FatError> {
        let stop = run.start + set.len();
        if run.end.is_some_and(|end| end < stop) && stop.is_multiple_of(SLOTS_PER_BLOCK) {
            self.end_directory_at(blocks, stop / SLOTS_PER_BLOCK)?;
        }
        let first = run.end.map_or(run.start, |end| end.min(run.start)) / SLOTS_PER_BLOCK;
        for number in first..=(stop - 1) / SLOTS_PER_BLOCK {
            let image = self.dir_block(blocks[number])?;
            let new = compose(image, number * SLOTS_PER_BLOCK, run, set);
            self.staged.put_dir(blocks[number], new);
        }
        Ok(())
    }

    /// Make sure block `number`, if the directory has it, ends the listing.
    fn end_directory_at(&mut self, blocks: &[u64], number: usize) -> Result<(), FatError> {
        let Some(&lba) = blocks.get(number) else {
            return Ok(());
        };
        let mut image = self.dir_block(lba)?;
        if image[0] != END {
            image[..DIR_ENTRY_SIZE].fill(0);
            self.staged.put_dir(lba, image);
        }
        Ok(())
    }

    /// Stage removal of an entry set, the block with the short entry first.
    pub(super) fn delete_slots(&mut self, slots: &[Slot]) -> Result<(), FatError> {
        let mut done: Vec<u64> = Vec::new();
        for slot in slots.iter().rev() {
            if done.contains(&slot.block) {
                continue;
            }
            done.push(slot.block);
            let mut image = self.dir_block(slot.block)?;
            for other in slots.iter().filter(|s| s.block == slot.block) {
                image[other.index * DIR_ENTRY_SIZE] = DELETED;
            }
            self.staged.put_dir(slot.block, image);
        }
        Ok(())
    }

    /// Replace the set at `old` by `set` in one block write. `false` when the
    /// sets cannot share a block.
    pub(super) fn replace_in_block(
        &mut self,
        dir: u32,
        old: &[Slot],
        set: &[PreparedEntry],
    ) -> Result<bool, FatError> {
        let block = old[0].block;
        if set.len() > SLOTS_PER_BLOCK || old.iter().any(|s| s.block != block) {
            return Ok(false);
        }
        let mut image = self.dir_block(block)?;
        for slot in old {
            image[slot.index * DIR_ENTRY_SIZE] = DELETED;
        }
        let Some(run) = RunFinder::new(set.len()).block(0, &image) else {
            return Ok(false);
        };
        if run.end.is_some() && run.start + set.len() == SLOTS_PER_BLOCK {
            let blocks = self.dir_blocks(dir)?;
            let here = blocks.iter().position(|&b| b == block);
            let here = here.ok_or(FatError::Corrupt("entry outside its directory"))?;
            self.end_directory_at(&blocks, here + 1)?;
        }
        self.staged.put_dir(block, compose(image, 0, &run, set));
        Ok(true)
    }

    /// Stage an edit of the single slot `slot`.
    pub(super) fn patch_slot(
        &mut self,
        slot: Slot,
        edit: impl FnOnce(&mut [u8]),
    ) -> Result<(), FatError> {
        let mut image = self.dir_block(slot.block)?;
        let at = slot.index * DIR_ENTRY_SIZE;
        edit(&mut image[at..at + DIR_ENTRY_SIZE]);
        self.staged.put_dir(slot.block, image);
        Ok(())
    }
}
