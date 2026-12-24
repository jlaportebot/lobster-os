//! `flush`: write the staged changes in phases, with a device barrier after
//! each, so that a cut at any point leaves every file old or new.
//!
//! 1. content of new clusters, and appended bytes past a file's old end
//! 2. FAT entries of new clusters, in every copy
//! 3. directory blocks and directory chain links, one barrier each
//! 4. FAT entries of replaced or deleted chains set free
//! 5. FSInfo
//!
//! A change leaves the staged set only after its barrier succeeded, so calling
//! `flush` again after an error finishes the job.

use super::disk::Block;
use super::fat::FAT_FREE;
use super::staged::Step;
use super::volume::Mark;
use super::{FatError, FatVolume};
use alloc::collections::BTreeMap;

/// Byte range and value of the FSInfo lead signature.
const LEAD_SIGNATURE: (usize, u32) = (0, 0x4161_5252);
/// Byte range and value of the FSInfo structure signature.
const STRUCT_SIGNATURE: (usize, u32) = (484, 0x6141_7272);
/// Byte range and value of the FSInfo trail signature.
const TRAIL_SIGNATURE: (usize, u32) = (508, 0xAA55_0000);
/// Offset of the free cluster count.
const OFF_FREE_COUNT: usize = 488;
/// Offset of the next-free hint.
const OFF_NEXT_FREE: usize = 492;
/// FSInfo value for "unknown".
const UNKNOWN: u32 = 0xFFFF_FFFF;

impl FatVolume<'_> {
    /// Make every completed operation durable.
    ///
    /// On error the staged changes are kept; call `flush` again to finish.
    pub fn flush(&mut self) -> Result<(), FatError> {
        let result = self.flush_phases();
        if result.is_err() {
            self.fat.forget();
        }
        result
    }

    fn flush_phases(&mut self) -> Result<(), FatError> {
        if self.mark != Mark::Dirty && !self.staged.is_empty() {
            self.set_marks(true)?;
            self.mark = Mark::Dirty;
        }
        self.flush_data()?;
        self.flush_new_entries()?;
        self.flush_steps()?;
        self.flush_frees()?;
        self.flush_fsinfo()?;
        self.disk.barrier()?;
        // Only now: a failed barrier must make the retry write FSInfo again.
        self.staged.fsinfo = false;
        self.staged.shrunk = false;
        Ok(())
    }

    fn flush_data(&mut self) -> Result<(), FatError> {
        if self.staged.data.is_empty() && self.staged.blocks.is_empty() {
            return Ok(());
        }
        for (&cluster, bytes) in &self.staged.data {
            self.disk
                .write_run(self.geo.cluster_block(cluster), bytes)?;
        }
        for (&lba, block) in &self.staged.blocks {
            self.disk.write(lba, block)?;
        }
        self.disk.barrier()?;
        self.staged.data.clear();
        self.staged.blocks.clear();
        Ok(())
    }

    fn flush_new_entries(&mut self) -> Result<(), FatError> {
        if self.staged.fat_alloc.is_empty() {
            return Ok(());
        }
        self.fat
            .write_entries(self.disk, &self.geo, &self.staged.fat_alloc)?;
        self.disk.barrier()?;
        self.staged.fat_alloc.clear();
        Ok(())
    }

    fn flush_steps(&mut self) -> Result<(), FatError> {
        while let Some(step) = self.staged.steps.front().cloned() {
            match &step {
                Step::Dir(lba, image) => self.disk.write(*lba, image)?,
                Step::Link(prev, next) => {
                    let entry = BTreeMap::from([(*prev, *next)]);
                    self.fat.write_entries(self.disk, &self.geo, &entry)?;
                }
            }
            self.disk.barrier()?;
            self.staged.steps.pop_front();
        }
        // Kept until here: a later step may change the same link again.
        self.staged.links.clear();
        self.staged.dir.clear();
        Ok(())
    }

    fn flush_frees(&mut self) -> Result<(), FatError> {
        if self.staged.fat_free.is_empty() {
            return Ok(());
        }
        let frees = self
            .staged
            .fat_free
            .iter()
            .map(|&c| (c, FAT_FREE))
            .collect();
        self.fat.write_entries(self.disk, &self.geo, &frees)?;
        self.disk.barrier()?;
        self.staged.fat_free.clear();
        Ok(())
    }

    fn flush_fsinfo(&mut self) -> Result<(), FatError> {
        if !self.staged.fsinfo {
            return Ok(());
        }
        if let Some(lba) = self.geo.fs_info_block() {
            let mut sector = self.disk.read(lba)?;
            if has_signatures(&sector) {
                let free = self.fat.count_free(self.disk, &self.geo)?;
                // A hint only: where the next search starts.
                let next = match self.geo.is_cluster(self.free_hint) {
                    true => self.free_hint,
                    false => UNKNOWN,
                };
                sector[OFF_FREE_COUNT..OFF_FREE_COUNT + 4].copy_from_slice(&free.to_le_bytes());
                sector[OFF_NEXT_FREE..OFF_NEXT_FREE + 4].copy_from_slice(&next.to_le_bytes());
                self.disk.write(lba, &sector)?;
            }
        }
        Ok(())
    }
}

/// True when the block really is an FSInfo sector.
fn has_signatures(sector: &Block) -> bool {
    [LEAD_SIGNATURE, STRUCT_SIGNATURE, TRAIL_SIGNATURE]
        .iter()
        .all(|&(at, value)| sector[at..at + 4] == value.to_le_bytes())
}
