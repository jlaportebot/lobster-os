//! ext2 orphan list (`s_last_orphan` / `i_dtime` chain).
//!
//! When an open inode's link count drops to zero, it is pushed onto the
//! superblock's singly-linked orphan list using `i_dtime` as the next-orphan
//! pointer. At last close it is unlinked from the list and freed. On mount,
//! any leftover orphan chain from an unclean shutdown is reclaimed so
//! `e2fsck` sees a clean filesystem.

use super::layout::{put32, INODE_LEN, MIN_DELETED_DTIME, SUPERBLOCK_OFFSET};
use super::map;
use super::volume::Volume;
use crate::vfs::types::{FileKind, Result};
use alloc::vec::Vec;

const LAST_ORPHAN_SB_OFFSET: usize = 232;

impl Volume {
    /// Persist `s_last_orphan` in the on-disk superblock.
    pub fn write_last_orphan(&mut self, head: u32) -> Result<()> {
        self.disk.sb.set_last_orphan(head);
        let size = self.disk.block_size() as u64;
        let block = (SUPERBLOCK_OFFSET / size) as u32;
        let at = (SUPERBLOCK_OFFSET % size) as usize + LAST_ORPHAN_SB_OFFSET;
        self.disk
            .store
            .edit(block, at, 4, |out| put32(out, 0, head))
    }

    /// Push `ino` onto the head of the orphan list. Its `i_dtime` is updated
    /// in memory; the caller writes the inode record (or `orphan_add` writes
    /// the superblock pointer after the inode record is staged).
    pub fn orphan_add(&mut self, ino: u32) -> Result<()> {
        let head = self.disk.sb.last_orphan();
        if head == ino {
            return Ok(());
        }
        self.node(ino)?.raw.set_dtime(head);
        let bytes = self.node(ino)?.raw.0;
        let (block, at) = self.disk.inode_position(ino)?;
        self.disk
            .store
            .edit(block, at, INODE_LEN, |out| out.copy_from_slice(&bytes))?;
        self.disk.store.commit()?;
        self.disk.store.barrier()?;
        self.write_last_orphan(ino)?;
        self.disk.store.commit()
    }

    /// Remove `ino` from the orphan list if it is currently linked in.
    pub fn orphan_remove(&mut self, target: u32) -> Result<()> {
        let mut prev: u32 = 0;
        let mut cur = self.disk.sb.last_orphan();
        let max_ino = self.disk.sb.inodes_count();
        let limit = max_ino.max(1);
        for _ in 0..limit {
            if cur == 0 || cur > max_ino {
                return Ok(());
            }
            let next = self.node(cur)?.raw.dtime();
            if cur == target {
                if prev == 0 {
                    self.write_last_orphan(next)?;
                } else {
                    self.node(prev)?.raw.set_dtime(next);
                    let bytes = self.node(prev)?.raw.0;
                    let (block, at) = self.disk.inode_position(prev)?;
                    self.disk
                        .store
                        .edit(block, at, INODE_LEN, |out| out.copy_from_slice(&bytes))?;
                }
                return self.disk.store.commit();
            }
            prev = cur;
            cur = next;
        }
        Ok(())
    }

    /// Walk and reclaim any leftover orphan inodes found at mount time.
    pub fn recover_orphans(&mut self) -> Result<()> {
        if self.disk.sb.last_orphan() == 0 {
            return Ok(());
        }
        if self.disk.store.check_writable().is_err() {
            return Ok(());
        }
        let max_ino = self.disk.sb.inodes_count();
        let limit = max_ino.max(1);
        for _ in 0..limit {
            let ino = self.disk.sb.last_orphan();
            if ino == 0 || ino > max_ino {
                if ino != 0 {
                    self.write_last_orphan(0)?;
                    self.disk.store.commit()?;
                }
                break;
            }
            let raw_next = self.node(ino)?.raw.dtime();
            let next = if raw_next <= max_ino { raw_next } else { 0 };
            let is_dir = self
                .node(ino)?
                .raw
                .attr()
                .map(|a| a.kind == FileKind::Directory)
                .unwrap_or(false);
            let freed = self.reclaim_orphan_blocks(ino)?;
            self.write_last_orphan(next)?;
            self.node(ino)?.raw.set_dtime(MIN_DELETED_DTIME);
            let bytes = self.node(ino)?.raw.0;
            let (block, at) = self.disk.inode_position(ino)?;
            self.disk
                .store
                .edit(block, at, INODE_LEN, |out| out.copy_from_slice(&bytes))?;
            self.disk.store.commit()?;
            self.disk.store.barrier()?;
            self.free_after_barrier(&freed)?;
            self.disk.free_inode(ino, is_dir)?;
            self.disk.store.commit()?;
            self.nodes.remove(&ino);
        }
        Ok(())
    }

    fn reclaim_orphan_blocks(&mut self, ino: u32) -> Result<Vec<u32>> {
        let size = self.disk.block_size();
        let (disk, node) = self.split(ino)?;
        let freed = match super::data::has_block_map(&node.raw, size)? {
            true => map::unmap_from(disk, &mut node.raw, 0)?,
            false => Vec::new(),
        };
        Ok(freed)
    }
}
