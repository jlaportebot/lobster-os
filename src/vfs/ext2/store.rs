//! Block I/O with ordered writes.
//!
//! Metadata blocks are cached and written through at [`Store::commit`], in three
//! stages with a write barrier between them: *first* writes (bitmaps and the
//! content of new metadata blocks), *early* writes (inode records and other
//! edits) and *late* writes (the pointers and directory entries that make those
//! reachable). So nothing on the device refers to a block that is still marked
//! free or does not yet hold its content. Any device error makes the store refuse all
//! further changes, because the cache may then differ from the device.

use crate::fs::block_dev::BlockDevice;
use crate::vfs::types::{Errno, Result};
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;
use alloc::vec::Vec;

pub type Device = Arc<dyn BlockDevice + Send + Sync>;

pub const SECTOR: usize = 512;
/// Metadata blocks kept in memory.
const CACHE_BLOCKS: usize = 512;

struct Patch {
    block: u32,
    at: usize,
    bytes: Vec<u8>,
}

pub struct Store {
    device: Device,
    start_sector: u64,
    block_size: usize,
    cache: BTreeMap<u32, Box<[u8]>>,
    /// Sectors changed in the cache and due in the first stage.
    first: BTreeSet<(u32, usize)>,
    /// Sectors changed in the cache and due in the second stage.
    early: BTreeSet<(u32, usize)>,
    late: Vec<Patch>,
    dead: bool,
}

impl Store {
    pub fn new(device: Device, start_sector: u64, block_size: usize) -> Self {
        Store {
            device,
            start_sector,
            block_size,
            cache: BTreeMap::new(),
            first: BTreeSet::new(),
            early: BTreeSet::new(),
            late: Vec::new(),
            dead: false,
        }
    }

    pub fn block_size(&self) -> usize {
        self.block_size
    }

    /// `EROFS` once a write or barrier has failed.
    pub fn check_writable(&self) -> Result<()> {
        match self.dead || self.device.read_only() {
            true => Err(Errno::EROFS),
            false => Ok(()),
        }
    }

    fn fail(&mut self) -> Errno {
        self.dead = true;
        self.cache.clear();
        self.first.clear();
        self.early.clear();
        self.late.clear();
        Errno::EIO
    }

    fn sector_of(&self, block: u32) -> u64 {
        self.start_sector + u64::from(block) * (self.block_size / SECTOR) as u64
    }

    /// Read whole blocks from the device, past the cache: file data.
    pub fn read_data(&self, first: u32, out: &mut [u8]) -> Result<()> {
        self.device
            .read_blocks(self.sector_of(first), out, out.len() / SECTOR)
            .map_err(|_| Errno::EIO)
    }

    /// Write whole data blocks now; they are durable after the next barrier.
    pub fn write_data(&mut self, first: u32, data: &[u8]) -> Result<()> {
        self.check_writable()?;
        let blocks = (data.len() / self.block_size) as u32;
        (first..first + blocks).for_each(|block| self.forget(block));
        let sector = self.sector_of(first);
        match self.device.write_blocks(sector, data, data.len() / SECTOR) {
            Ok(()) => Ok(()),
            Err(_) => Err(self.fail()),
        }
    }

    pub fn block(&mut self, block: u32) -> Result<&[u8]> {
        self.load(block).map(|data| &**data)
    }

    fn load(&mut self, block: u32) -> Result<&mut Box<[u8]>> {
        if !self.cache.contains_key(&block) {
            self.trim();
            let mut data = alloc::vec![0; self.block_size].into_boxed_slice();
            self.read_data(block, &mut data)?;
            self.cache.insert(block, data);
        }
        self.cache.get_mut(&block).ok_or(Errno::EIO)
    }

    /// Drop the cached blocks that hold nothing still to be written, once
    /// there are too many.
    fn trim(&mut self) {
        if self.cache.len() < CACHE_BLOCKS {
            return;
        }
        let dirty: BTreeSet<u32> = self
            .first
            .iter()
            .chain(&self.early)
            .map(|&(block, _)| block)
            .collect();
        self.cache.retain(|block, _| dirty.contains(block));
    }

    /// How many metadata blocks are in memory.
    #[cfg(test)]
    pub fn cached(&self) -> usize {
        self.cache.len()
    }

    fn sectors(block: u32, at: usize, len: usize) -> impl Iterator<Item = (u32, usize)> {
        (at / SECTOR..(at + len).div_ceil(SECTOR)).map(move |sector| (block, sector))
    }

    fn mark(&mut self, block: u32, at: usize, len: usize) {
        self.early.extend(Self::sectors(block, at, len));
    }

    /// Change one byte of a bitmap, before anything that relies on it.
    pub fn edit_map(&mut self, block: u32, at: usize, change: impl FnOnce(&mut u8)) -> Result<()> {
        self.check_writable()?;
        change(&mut self.load(block)?[at]);
        self.first.extend(Self::sectors(block, at, 1));
        Ok(())
    }

    /// Change `len` bytes at `at`, in the second stage.
    pub fn edit(
        &mut self,
        block: u32,
        at: usize,
        len: usize,
        change: impl FnOnce(&mut [u8]),
    ) -> Result<()> {
        self.check_writable()?;
        change(&mut self.load(block)?[at..at + len]);
        self.mark(block, at, len);
        Ok(())
    }

    /// Give a new block its content without reading it, in the first stage.
    pub fn replace(&mut self, block: u32, data: Box<[u8]>) -> Result<()> {
        self.check_writable()?;
        self.trim();
        self.first.extend(Self::sectors(block, 0, data.len()));
        self.cache.insert(block, data);
        Ok(())
    }

    /// Change bytes in the last stage. Until the commit the cache keeps the
    /// old bytes; [`Store::peek32`] sees the new ones.
    pub fn later(&mut self, block: u32, at: usize, bytes: &[u8]) -> Result<()> {
        self.check_writable()?;
        self.load(block)?;
        let bytes = bytes.to_vec();
        self.late.push(Patch { block, at, bytes });
        Ok(())
    }

    /// Change bytes so that those in the sector that `commit` falls in are
    /// written late and the others early.
    pub fn split(&mut self, block: u32, at: usize, bytes: &[u8], commit: usize) -> Result<()> {
        let sector = commit / SECTOR * SECTOR;
        let low = sector.saturating_sub(at).min(bytes.len());
        let high = (sector + SECTOR).saturating_sub(at).min(bytes.len());
        for (from, to) in [(0, low), (high, bytes.len())] {
            if from < to {
                self.edit(block, at + from, to - from, |out| {
                    out.copy_from_slice(&bytes[from..to])
                })?;
            }
        }
        match low < high {
            true => self.later(block, at + low, &bytes[low..high]),
            false => Ok(()),
        }
    }

    /// The little-endian word at `at` as it will be after the commit.
    pub fn peek32(&mut self, block: u32, at: usize) -> Result<u32> {
        let patched = self
            .late
            .iter()
            .rev()
            .find(|p| p.block == block && p.at == at && p.bytes.len() == 4);
        if let Some(p) = patched {
            return Ok(u32::from_le_bytes([
                p.bytes[0], p.bytes[1], p.bytes[2], p.bytes[3],
            ]));
        }
        Ok(super::layout::le32(self.block(block)?, at))
    }

    /// The block was freed: its cached copy and pending writes are void.
    pub fn forget(&mut self, block: u32) {
        self.cache.remove(&block);
        self.first.retain(|&(b, _)| b != block);
        self.early.retain(|&(b, _)| b != block);
        self.late.retain(|p| p.block != block);
    }

    fn write_sectors(&mut self, sectors: BTreeSet<(u32, usize)>) -> Result<()> {
        for (block, sector) in sectors {
            let mut out = [0; SECTOR];
            let Some(data) = self.cache.get(&block) else {
                return Err(self.fail());
            };
            out.copy_from_slice(&data[sector * SECTOR..(sector + 1) * SECTOR]);
            let at = self.sector_of(block) + sector as u64;
            if self.device.write_block(at, &out).is_err() {
                return Err(self.fail());
            }
        }
        Ok(())
    }

    /// Make everything written so far durable.
    pub fn barrier(&mut self) -> Result<()> {
        if self.dead {
            return Err(Errno::EIO);
        }
        self.device.flush().map_err(|_| self.fail())
    }

    /// Write the stages in order, with a barrier between one that has writes
    /// and the next.
    pub fn commit(&mut self) -> Result<()> {
        let first = core::mem::take(&mut self.first);
        let early = core::mem::take(&mut self.early);
        let only_first = !first.is_empty() && early.is_empty();
        let more = !early.is_empty() || !self.late.is_empty();
        let had_first = !first.is_empty();
        self.write_sectors(first)?;
        if had_first && more {
            self.barrier()?;
        }
        self.write_sectors(early)?;
        if !self.late.is_empty() {
            // The barrier also covers file data written before this commit.
            if !only_first {
                self.barrier()?;
            }
            for patch in core::mem::take(&mut self.late) {
                let end = patch.at + patch.bytes.len();
                self.load(patch.block)?[patch.at..end].copy_from_slice(&patch.bytes);
                self.mark(patch.block, patch.at, patch.bytes.len());
            }
            let late = core::mem::take(&mut self.early);
            self.write_sectors(late)?;
        }
        Ok(())
    }
}
