//! The block map of an inode: direct, indirect, double and triple indirect.

use super::alloc::Disk;
use super::layout::{le32, put32, RawInode, DIRECT, IND_SLOT};
use crate::vfs::types::{Errno, Result};
use alloc::collections::BTreeSet;
use alloc::vec::Vec;

/// Where logical block `lblock` hangs: an inode slot and the indexes to follow
/// from it through `depth` indirect blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Path {
    pub slot: usize,
    pub depth: usize,
    pub index: [usize; 3],
}

pub fn path(lblock: u64, block_size: usize) -> Result<Path> {
    let ptrs = (block_size / 4) as u64;
    if lblock < DIRECT {
        let slot = lblock as usize;
        return Ok(Path {
            slot,
            depth: 0,
            index: [0; 3],
        });
    }
    let mut rest = lblock - DIRECT;
    let mut span = ptrs;
    for depth in 1..=3 {
        if rest < span {
            let mut index = [0; 3];
            for level in (0..depth).rev() {
                index[level] = (rest % ptrs) as usize;
                rest /= ptrs;
            }
            let slot = IND_SLOT + depth - 1;
            return Ok(Path { slot, depth, index });
        }
        rest -= span;
        span *= ptrs;
    }
    Err(Errno::EFBIG)
}

/// The block holding `lblock`, or 0 for a hole.
pub fn lookup(disk: &mut Disk, raw: &RawInode, lblock: u64) -> Result<u32> {
    let path = path(lblock, disk.block_size())?;
    let mut block = raw.block(path.slot);
    for &index in &path.index[..path.depth] {
        if block == 0 {
            break;
        }
        block = disk.store.peek32(block, index * 4)?;
    }
    Ok(block)
}

/// An inode's map while blocks are being added to it. Pointers placed in a
/// block allocated by this mapper are written early; pointers placed in a
/// block that was already there are written late, after what they point to.
pub struct Mapper<'a> {
    pub disk: &'a mut Disk,
    pub raw: &'a mut RawInode,
    fresh: BTreeSet<u32>,
    pub goal: u32,
}

impl<'a> Mapper<'a> {
    pub fn new(disk: &'a mut Disk, raw: &'a mut RawInode, goal: u32) -> Self {
        Mapper {
            disk,
            raw,
            fresh: BTreeSet::new(),
            goal,
        }
    }

    fn take(&mut self) -> Result<u32> {
        let block = self.disk.alloc_block(self.goal)?;
        self.goal = block + 1;
        let sectors = (self.disk.block_size() / 512) as u32;
        self.raw.set_sectors(self.raw.sectors() + sectors);
        Ok(block)
    }

    fn set_pointer(&mut self, block: u32, index: usize, target: u32) -> Result<()> {
        if self.fresh.contains(&block) {
            return self
                .disk
                .store
                .edit(block, index * 4, 4, |out| put32(out, 0, target));
        }
        self.disk
            .store
            .later(block, index * 4, &target.to_le_bytes())
    }

    /// A new, empty indirect block.
    fn new_table(&mut self) -> Result<u32> {
        let block = self.take()?;
        let empty = alloc::vec![0; self.disk.block_size()].into_boxed_slice();
        self.disk.store.replace(block, empty)?;
        self.fresh.insert(block);
        Ok(block)
    }

    /// The block for `lblock`, allocating it and the tables above it. The
    /// flag says that it is new, so its content is whatever the caller writes.
    pub fn map(&mut self, lblock: u64) -> Result<(u32, bool)> {
        let path = path(lblock, self.disk.block_size())?;
        let mut block = self.raw.block(path.slot);
        let mut added = false;
        if block == 0 {
            block = match path.depth {
                0 => self.take()?,
                _ => self.new_table()?,
            };
            self.raw.set_block(path.slot, block);
            added = path.depth == 0;
        }
        for level in 0..path.depth {
            let index = path.index[level];
            let mut child = self.disk.store.peek32(block, index * 4)?;
            if child == 0 {
                let leaf = level + 1 == path.depth;
                child = match leaf {
                    true => self.take()?,
                    false => self.new_table()?,
                };
                self.set_pointer(block, index, child)?;
                added = leaf;
            }
            block = child;
        }
        Ok((block, added))
    }
}

/// Cut the subtree at `block` (`depth` 0 is a data block) that covers logical
/// blocks from `base`, keeping those below `keep`. Returns whether the block
/// itself goes; freed blocks are collected, not yet returned to the bitmap.
fn cut(
    disk: &mut Disk,
    (block, depth, base): (u32, usize, u64),
    keep: u64,
    freed: &mut Vec<u32>,
) -> Result<bool> {
    let ptrs = (disk.block_size() / 4) as u64;
    let span = ptrs.pow(depth as u32);
    if block == 0 || base + span <= keep {
        return Ok(false);
    }
    if depth > 0 {
        let table = disk.store.block(block)?.to_vec();
        for index in 0..ptrs {
            let child = le32(&table, index as usize * 4);
            let node = (child, depth - 1, base + index * (span / ptrs));
            if cut(disk, node, keep, freed)? && base < keep {
                disk.store
                    .edit(block, index as usize * 4, 4, |out| out.fill(0))?;
            }
        }
    }
    if base >= keep {
        freed.push(block);
    }
    Ok(base >= keep)
}

/// Drop every block at or past logical block `keep` from the map. The caller
/// writes the inode, issues a barrier and only then frees what is returned.
pub fn unmap_from(disk: &mut Disk, raw: &mut RawInode, keep: u64) -> Result<Vec<u32>> {
    let ptrs = (disk.block_size() / 4) as u64;
    let mut freed = Vec::new();
    let roots = (0..DIRECT)
        .map(|i| (i as usize, 0, i))
        .chain([
            (IND_SLOT, 1, DIRECT),
            (IND_SLOT + 1, 2, DIRECT + ptrs),
            (IND_SLOT + 2, 3, DIRECT + ptrs + ptrs * ptrs),
        ]);
    for (slot, depth, base) in roots {
        if cut(disk, (raw.block(slot), depth, base), keep, &mut freed)? {
            raw.set_block(slot, 0);
        }
    }
    let sectors = (freed.len() * disk.block_size() / 512) as u32;
    raw.set_sectors(raw.sectors().saturating_sub(sectors));
    Ok(freed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_cover_all_four_levels() {
        let at = |l| path(l, 1024).map(|p| (p.slot, p.index));
        assert_eq!(at(11), Ok((11, [0, 0, 0])));
        assert_eq!(at(12), Ok((12, [0, 0, 0])));
        assert_eq!(at(12 + 256), Ok((13, [0, 0, 0])));
        assert_eq!(at(12 + 256 + 257), Ok((13, [1, 1, 0])));
        assert_eq!(at(12 + 256 + 65536), Ok((14, [0, 0, 0])));
        assert_eq!(at(12 + 256 + 65536 + 65536 + 258), Ok((14, [1, 1, 2])));
        assert_eq!(at(12 + 256 + 65536 + 16_777_216), Err(Errno::EFBIG));
    }
}
