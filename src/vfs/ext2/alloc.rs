//! The volume's geometry and its block and inode bitmaps.

use super::layout::{GroupDesc, SuperBlock, DESC_LEN, SUPERBLOCK_LEN, SUPERBLOCK_OFFSET};
use super::store::{Store, SECTOR};
use crate::vfs::types::{Errno, Result};
use alloc::vec::Vec;

/// Which bitmap of a group.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Map {
    Blocks,
    Inodes,
}

pub struct Disk {
    pub store: Store,
    pub sb: SuperBlock,
    pub groups: Vec<GroupDesc>,
    /// Blocks promised to dirty pages that have none yet.
    pub reserved: u64,
    /// The volume is marked dirty on the device.
    pub marked_dirty: bool,
}

fn test(bits: &[u8], bit: u32) -> bool {
    bits[bit as usize / 8] & (1 << (bit % 8)) != 0
}

/// The first clear bit of the first `limit`, searching from `goal` round.
fn first_clear(bits: &[u8], goal: u32, limit: u32) -> Option<u32> {
    let goal = goal.min(limit.saturating_sub(1));
    let mut candidates = (goal..limit).chain(0..goal);
    candidates.find(|&bit| !test(bits, bit))
}

impl Disk {
    pub fn block_size(&self) -> usize {
        self.store.block_size()
    }

    pub fn block_of_bit(&self, group: usize, bit: u32) -> u32 {
        self.sb.first_data_block() + group as u32 * self.sb.blocks_per_group() + bit
    }

    fn blocks_in_group(&self, group: usize) -> u32 {
        let start = self.block_of_bit(group, 0);
        (self.sb.blocks_count() - start).min(self.sb.blocks_per_group())
    }

    fn map_block(&self, group: usize, map: Map) -> u32 {
        match map {
            Map::Blocks => self.groups[group].block_bitmap,
            Map::Inodes => self.groups[group].inode_bitmap,
        }
    }

    fn set_bit(&mut self, group: usize, map: Map, bit: u32, value: bool) -> Result<()> {
        let block = self.map_block(group, map);
        let mask = 1u8 << (bit % 8);
        let at = bit as usize / 8;
        if test(self.store.block(block)?, bit) == value {
            // A bitmap that disagrees with what refers to it: do not go on.
            return Err(Errno::EIO);
        }
        self.store.edit_map(block, at, |byte| *byte ^= mask)
    }

    pub fn free_blocks(&self) -> u64 {
        self.groups.iter().map(|g| u64::from(g.free_blocks)).sum()
    }

    pub fn free_inodes(&self) -> u64 {
        self.groups.iter().map(|g| u64::from(g.free_inodes)).sum()
    }

    /// `ENOSPC` unless `count` blocks are free and not promised to others.
    pub fn require_space(&self, count: u64) -> Result<()> {
        match self.free_blocks().saturating_sub(self.reserved) >= count {
            true => Ok(()),
            false => Err(Errno::ENOSPC),
        }
    }

    /// Take a free block, at `goal` or the next one after it.
    pub fn alloc_block(&mut self, goal: u32) -> Result<u32> {
        let relative = goal.saturating_sub(self.sb.first_data_block());
        let per_group = self.sb.blocks_per_group();
        let (first, mut bit) = ((relative / per_group) as usize, relative % per_group);
        let count = self.groups.len();
        for step in 0..count {
            let group = (first + step) % count;
            if self.groups[group].free_blocks > 0 {
                let block = self.map_block(group, Map::Blocks);
                let limit = self.blocks_in_group(group);
                if let Some(found) = first_clear(self.store.block(block)?, bit, limit) {
                    self.set_bit(group, Map::Blocks, found, true)?;
                    self.groups[group].free_blocks -= 1;
                    return Ok(self.block_of_bit(group, found));
                }
            }
            bit = 0;
        }
        Err(Errno::ENOSPC)
    }

    /// Return a block. Whatever pointed at it must already be gone from the
    /// device.
    pub fn free_block(&mut self, block: u32) -> Result<()> {
        let first = self.sb.first_data_block();
        if block < first || block >= self.sb.blocks_count() {
            return Err(Errno::EIO);
        }
        let relative = block - first;
        let group = (relative / self.sb.blocks_per_group()) as usize;
        self.store.forget(block);
        let bit = relative % self.sb.blocks_per_group();
        self.set_bit(group, Map::Blocks, bit, false)?;
        self.groups[group].free_blocks += 1;
        Ok(())
    }

    /// Take a free inode, preferably in `group`.
    pub fn alloc_inode(&mut self, group: usize, is_dir: bool) -> Result<u32> {
        let count = self.groups.len();
        let per_group = self.sb.inodes_per_group();
        for step in 0..count {
            let group = (group + step) % count;
            if self.groups[group].free_inodes == 0 {
                continue;
            }
            let block = self.map_block(group, Map::Inodes);
            // Reserved inodes are marked used by mkfs.
            if let Some(bit) = first_clear(self.store.block(block)?, 0, per_group) {
                self.set_bit(group, Map::Inodes, bit, true)?;
                self.groups[group].free_inodes -= 1;
                self.groups[group].used_dirs += u16::from(is_dir);
                return Ok(group as u32 * per_group + bit + 1);
            }
        }
        Err(Errno::ENOSPC)
    }

    pub fn free_inode(&mut self, ino: u32, is_dir: bool) -> Result<()> {
        let per_group = self.sb.inodes_per_group();
        let group = ((ino - 1) / per_group) as usize;
        self.set_bit(group, Map::Inodes, (ino - 1) % per_group, false)?;
        self.groups[group].free_inodes += 1;
        let dirs = &mut self.groups[group].used_dirs;
        *dirs = dirs.saturating_sub(u16::from(is_dir));
        Ok(())
    }

    /// The block and offset of an inode's record.
    pub fn inode_position(&self, ino: u32) -> Result<(u32, usize)> {
        if ino == 0 || ino > self.sb.inodes_count() {
            return Err(Errno::EIO);
        }
        let per_group = self.sb.inodes_per_group();
        let group = ((ino - 1) / per_group) as usize;
        let byte = ((ino - 1) % per_group) as usize * self.sb.inode_size();
        let table = self.groups.get(group).ok_or(Errno::EIO)?.inode_table;
        let block = table + (byte / self.block_size()) as u32;
        Ok((block, byte % self.block_size()))
    }

    /// Count the free bits again, after a mount that found the volume dirty:
    /// the counts on the device are only written by a sync.
    pub fn recount(&mut self) -> Result<()> {
        for group in 0..self.groups.len() {
            let blocks = self.blocks_in_group(group);
            let inodes = self.sb.inodes_per_group();
            let bitmap = self.store.block(self.map_block(group, Map::Blocks))?;
            let free_blocks = (0..blocks).filter(|&b| !test(bitmap, b)).count();
            let bitmap = self.store.block(self.map_block(group, Map::Inodes))?;
            let free_inodes = (0..inodes).filter(|&b| !test(bitmap, b)).count();
            self.groups[group].free_blocks = free_blocks as u16;
            self.groups[group].free_inodes = free_inodes as u16;
        }
        Ok(())
    }

    fn write_superblock(&mut self) -> Result<()> {
        let size = self.block_size() as u64;
        let block = (SUPERBLOCK_OFFSET / size) as u32;
        let at = (SUPERBLOCK_OFFSET % size) as usize;
        let sb = &self.sb.0;
        self.store
            .edit(block, at, SUPERBLOCK_LEN, |out| out.copy_from_slice(sb))
    }

    /// Mark the volume as needing a check, before the first change to it.
    pub fn mark_dirty(&mut self) -> Result<()> {
        if self.marked_dirty {
            return Ok(());
        }
        self.sb
            .set_state(self.sb.state() & !super::layout::STATE_VALID);
        self.write_superblock()?;
        self.store.commit()?;
        self.store.barrier()?;
        self.marked_dirty = true;
        Ok(())
    }

    fn write_counts(&mut self) -> Result<()> {
        let table = self.sb.first_data_block() + 1;
        let per_block = self.block_size() / DESC_LEN;
        for (group, desc) in self.groups.clone().iter().enumerate() {
            let block = table + (group / per_block) as u32;
            let at = group % per_block * DESC_LEN;
            self.store
                .edit(block, at, DESC_LEN, |out| desc.write_counts(out))?;
        }
        let free = (self.free_blocks() as u32, self.free_inodes() as u32);
        self.sb.set_free(free.0, free.1);
        self.write_superblock()
    }

    /// Write the counts and then mark the volume clean, with `clean_state`.
    pub fn mark_clean(&mut self, clean_state: u16) -> Result<()> {
        if !self.marked_dirty {
            return Ok(());
        }
        self.write_counts()?;
        self.store.commit()?;
        self.store.barrier()?;
        self.sb.set_state(clean_state);
        self.write_superblock()?;
        self.store.commit()?;
        self.store.barrier()?;
        self.marked_dirty = false;
        Ok(())
    }
}

const _: () = assert!(SUPERBLOCK_LEN.is_multiple_of(SECTOR));
