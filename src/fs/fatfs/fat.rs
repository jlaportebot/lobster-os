//! The on-disk FAT: a small block cache, free-cluster scans and entry writes.

use super::bpb::FatGeometry;
use super::disk::{Block, Disk, BLOCK};
use super::FatError;
use alloc::collections::BTreeMap;

/// FAT entry for a free cluster.
pub(super) const FAT_FREE: u32 = 0;
/// FAT entry of a cluster marked bad.
pub(super) const FAT_BAD: u32 = 0x0FFF_FFF7;
/// End-of-chain markers start here (FAT32 uses 0x0FFFFFF8..=0x0FFFFFFF).
pub(super) const FAT_EOC_MIN: u32 = 0x0FFF_FFF8;
/// Valid cluster bits (the top 4 bits of an entry are reserved).
pub(super) const FAT_MASK: u32 = 0x0FFF_FFFF;
/// First cluster number that may hold data.
pub(super) const FIRST_DATA_CLUSTER: u32 = 2;
/// Bytes occupied by one FAT entry.
const ENTRY_BYTES: usize = 4;
/// FAT entries in one block.
const ENTRIES_PER_BLOCK: u32 = (BLOCK / ENTRY_BYTES) as u32;
/// Blocks compared at a time when the FAT copies are made equal.
const MIRROR_RUN: usize = 8;
/// Maximum number of cached FAT blocks.
const CACHE_BLOCKS: usize = 64;

/// True when a FAT entry denotes the end of a chain.
pub(super) fn is_eoc(value: u32) -> bool {
    value >= FAT_EOC_MIN
}

/// Read-through cache of the active FAT. It only ever holds what is on disk.
pub(super) struct FatCache {
    blocks: BTreeMap<u64, Block>,
    /// Free entries on disk, once counted; every write keeps it up to date.
    free: Option<u32>,
}

impl FatCache {
    pub(super) fn new() -> Self {
        FatCache {
            blocks: BTreeMap::new(),
            free: None,
        }
    }

    /// Forget the free count too: after a failed write or barrier nobody
    /// knows what is on disk.
    pub(super) fn forget(&mut self) {
        self.blocks.clear();
        self.free = None;
    }

    /// Forget the cached blocks, so the next access reads the device again.
    pub(super) fn clear(&mut self) {
        self.blocks.clear();
    }

    fn block(&mut self, disk: Disk<'_>, lba: u64) -> Result<&Block, FatError> {
        if !self.blocks.contains_key(&lba) {
            let data = disk.read(lba)?;
            self.insert(lba, data);
        }
        self.blocks.get(&lba).ok_or(FatError::Io)
    }

    fn insert(&mut self, lba: u64, data: Block) {
        if self.blocks.len() >= CACHE_BLOCKS && !self.blocks.contains_key(&lba) {
            self.blocks.pop_first();
        }
        self.blocks.insert(lba, data);
    }

    /// The entry of `cluster` as it is on disk.
    pub(super) fn entry(
        &mut self,
        disk: Disk<'_>,
        geo: &FatGeometry,
        cluster: u32,
    ) -> Result<u32, FatError> {
        if !geo.is_cluster(cluster) {
            return Err(FatError::Corrupt("cluster out of range"));
        }
        let (lba, offset) = geo.fat_slot(cluster);
        Ok(entry_at(self.block(disk, lba)?, offset) & FAT_MASK)
    }

    /// The first cluster in `from..=to` whose entry on disk is free.
    pub(super) fn next_free(
        &mut self,
        disk: Disk<'_>,
        geo: &FatGeometry,
        from: u32,
        to: u32,
    ) -> Result<Option<u32>, FatError> {
        let mut cluster = from;
        while cluster <= to {
            let (lba, offset) = geo.fat_slot(cluster);
            let block = self.block(disk, lba)?;
            for raw in block[offset..].chunks_exact(ENTRY_BYTES) {
                if cluster > to {
                    break;
                }
                if raw[0] == 0 && raw[1] == 0 && raw[2] == 0 && raw[3] & 0x0F == 0 {
                    return Ok(Some(cluster));
                }
                cluster += 1;
            }
        }
        Ok(None)
    }

    /// FAT entry 1, which holds the volume's state bits.
    pub(super) fn reserved_entry(
        &mut self,
        disk: Disk<'_>,
        geo: &FatGeometry,
    ) -> Result<u32, FatError> {
        Ok(entry_at(self.block(disk, geo.fat_start())?, ENTRY_BYTES))
    }

    /// Write FAT entry 1 to all copies.
    pub(super) fn set_reserved_entry(
        &mut self,
        disk: Disk<'_>,
        geo: &FatGeometry,
        value: u32,
    ) -> Result<(), FatError> {
        let mut block = *self.block(disk, geo.fat_start())?;
        block[ENTRY_BYTES..2 * ENTRY_BYTES].copy_from_slice(&value.to_le_bytes());
        self.write_block(disk, geo, Some((geo.fat_start(), block)))
    }

    /// Make the other FAT copies equal to the one that is read.
    pub(super) fn mirror(&mut self, disk: Disk<'_>, geo: &FatGeometry) -> Result<(), FatError> {
        let end = geo.fat_start() + geo.fat_blocks();
        let mut active = [0u8; MIRROR_RUN * BLOCK];
        let mut other = [0u8; MIRROR_RUN * BLOCK];
        for lba in (geo.fat_start()..end).step_by(MIRROR_RUN) {
            let len = (end - lba).min(MIRROR_RUN as u64) as usize * BLOCK;
            disk.read_run(lba, &mut active[..len])?;
            for copy in 1..geo.fat_copies() {
                let at = lba + copy * geo.fat_blocks();
                disk.read_run(at, &mut other[..len])?;
                if active[..len] != other[..len] {
                    disk.write_run(at, &active[..len])?;
                }
            }
        }
        disk.barrier()
    }

    /// Number of free entries on disk.
    pub(super) fn count_free(
        &mut self,
        disk: Disk<'_>,
        geo: &FatGeometry,
    ) -> Result<u32, FatError> {
        if let Some(free) = self.free {
            return Ok(free);
        }
        let mut free = 0u32;
        let mut cluster = 0u32;
        while cluster <= geo.last_cluster() {
            let (lba, _) = geo.fat_slot(cluster);
            let block = self.block(disk, lba)?;
            // Entries 0 and 1 are reserved and the last block has a tail.
            let first = FIRST_DATA_CLUSTER.saturating_sub(cluster) as usize;
            let end = (geo.last_cluster() - cluster + 1).min(ENTRIES_PER_BLOCK) as usize;
            free += block
                .chunks_exact(ENTRY_BYTES)
                .take(end)
                .skip(first)
                .filter(|raw| raw[0] == 0 && raw[1] == 0 && raw[2] == 0 && raw[3] & 0x0F == 0)
                .count() as u32;
            cluster += ENTRIES_PER_BLOCK;
        }
        self.free = Some(free);
        Ok(free)
    }

    /// Write every `(cluster, value)` of `entries` to all FAT copies, one
    /// write per touched block per copy. The reserved top bits are kept.
    pub(super) fn write_entries(
        &mut self,
        disk: Disk<'_>,
        geo: &FatGeometry,
        entries: &BTreeMap<u32, u32>,
    ) -> Result<(), FatError> {
        let mut pending: Option<(u64, Block)> = None;
        for (&cluster, &value) in entries {
            let (lba, offset) = geo.fat_slot(cluster);
            if pending.is_some_and(|(at, _)| at != lba) {
                self.write_block(disk, geo, pending.take())?;
            }
            let (_, block) = match pending.as_mut() {
                Some(p) => p,
                None => pending.insert((lba, *self.block(disk, lba)?)),
            };
            let old = entry_at(block, offset);
            let (was, is) = (old & FAT_MASK == FAT_FREE, value & FAT_MASK == FAT_FREE);
            self.free = self.free.map(|n| n + u32::from(is) - u32::from(was));
            let kept = old & !FAT_MASK;
            let new = kept | (value & FAT_MASK);
            block[offset..offset + ENTRY_BYTES].copy_from_slice(&new.to_le_bytes());
        }
        self.write_block(disk, geo, pending)
    }

    fn write_block(
        &mut self,
        disk: Disk<'_>,
        geo: &FatGeometry,
        pending: Option<(u64, Block)>,
    ) -> Result<(), FatError> {
        let Some((lba, block)) = pending else {
            return Ok(());
        };
        for copy in 0..geo.fat_copies() {
            disk.write(lba + copy * geo.fat_blocks(), &block)?;
        }
        self.insert(lba, block);
        Ok(())
    }
}

fn entry_at(block: &Block, offset: usize) -> u32 {
    let mut raw = [0u8; ENTRY_BYTES];
    raw.copy_from_slice(&block[offset..offset + ENTRY_BYTES]);
    u32::from_le_bytes(raw)
}
