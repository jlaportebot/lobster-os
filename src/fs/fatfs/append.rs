//! Append and truncate in place.
//!
//! Old content is never rewritten with other bytes: an append writes only past
//! the old end, then links new clusters, and the size changes last. A cut
//! leaves the old size, possibly with a longer chain.
//!
//! One risk remains, the same as in Linux: when the old size ends inside a
//! sector, that sector is written again with the old bytes followed by the new
//! ones. If the card tears that sector write at a power cut, up to 511 bytes
//! that were already saved can be lost.

use super::directory::Found;
use super::disk::{Block, BLOCK};
use super::fat::FAT_EOC_MIN;
use super::path::components;
use super::{FatError, FatVolume};
use alloc::sync::Arc;

/// Bytes to add to a file: `data`, then zeros up to `len`.
struct Tail<'a> {
    data: &'a [u8],
    len: usize,
}

impl Tail<'_> {
    /// Copy what starts `skip` bytes into the tail over the zeros of `out`.
    fn fill(&self, skip: usize, out: &mut [u8]) {
        if let Some(rest) = self.data.get(skip..) {
            let take = rest.len().min(out.len());
            out[..take].copy_from_slice(&rest[..take]);
        }
    }
}

/// An existing file that is being changed.
struct Target {
    found: Found,
    chain: alloc::vec::Vec<u32>,
    size: usize,
}

impl FatVolume<'_> {
    /// Add `data` to the end of an existing file.
    pub fn append_file(&mut self, path: &str, data: &[u8]) -> Result<(), FatError> {
        self.flush_shrunk()?;
        self.atomically(|v| {
            let target = v.target(path)?;
            let len = data.len();
            v.extend(&target, &Tail { data, len })
        })
    }

    /// Cut an existing file to `len` bytes, or extend it with zeros.
    pub fn truncate_file(&mut self, path: &str, len: u32) -> Result<(), FatError> {
        // A shorter chain is written ahead of the directory blocks, so no
        // staged image that still shows a longer size may be waiting.
        if !self.staged.is_empty() {
            self.flush()?;
        }
        self.atomically(|v| {
            let target = v.target(path)?;
            let len = len as usize;
            match len.checked_sub(target.size) {
                // Same size: only preallocated clusters are left to free.
                Some(0) if target.chain.len() <= len.div_ceil(v.geo.cluster_bytes()) => Ok(()),
                Some(more @ 1..) => v.extend(
                    &target,
                    &Tail {
                        data: &[],
                        len: more,
                    },
                ),
                _ => v.shrink(&target, len),
            }
        })
    }

    /// A truncated file still has its old size on disk until a flush, so its
    /// cut-off bytes must not be overwritten before then.
    fn flush_shrunk(&mut self) -> Result<(), FatError> {
        match self.staged.shrunk {
            true => self.flush(),
            false => Ok(()),
        }
    }

    fn target(&mut self, path: &str) -> Result<Target, FatError> {
        if components(path)?.is_empty() {
            return Err(FatError::IsADirectory);
        }
        let (_, found) = self.lookup(path)?;
        if found.entry.is_dir() {
            return Err(FatError::IsADirectory);
        }
        let size = found.entry.file_size as usize;
        let chain = self.chain(found.entry.cluster(), self.geo.cluster_count())?;
        if (chain.len() as u64) * (self.geo.cluster_bytes() as u64) < size as u64 {
            return Err(FatError::Corrupt("file size exceeds its cluster chain"));
        }
        Ok(Target { found, chain, size })
    }

    fn extend(&mut self, target: &Target, tail: &Tail<'_>) -> Result<(), FatError> {
        let new = target
            .size
            .checked_add(tail.len)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(FatError::FileTooLarge)?;
        if tail.len == 0 {
            return Ok(());
        }
        let need = (new as usize).div_ceil(self.geo.cluster_bytes());
        self.fill_slack(target, tail, new as usize)?;
        let added = self.add_clusters(target, tail, need)?;
        if let (Some(&last), true) = (target.chain.last(), added != 0) {
            self.staged.link(last, added);
        }
        let first = target.chain.first().copied().unwrap_or(added);
        self.repoint(&target.found, first, new)
    }

    /// Stage the part of the tail that fits the clusters the file has.
    fn fill_slack(&mut self, target: &Target, tail: &Tail<'_>, new: usize) -> Result<(), FatError> {
        let cluster_bytes = self.geo.cluster_bytes();
        let from = target.size / cluster_bytes;
        let to = new.div_ceil(cluster_bytes).min(target.chain.len());
        for index in from..to {
            let cluster = target.chain[index];
            for part in 0..cluster_bytes / BLOCK {
                let start = index * cluster_bytes + part * BLOCK;
                if start + BLOCK > target.size && start < new {
                    self.fill_block(cluster, part, start, target.size, tail)?;
                }
            }
        }
        Ok(())
    }

    /// Stage block `part` of `cluster`, which starts at file offset `start`:
    /// the bytes before `size` stay, the tail follows.
    fn fill_block(
        &mut self,
        cluster: u32,
        part: usize,
        start: usize,
        size: usize,
        tail: &Tail<'_>,
    ) -> Result<(), FatError> {
        let lba = self.geo.cluster_block(cluster) + part as u64;
        let keep = size.saturating_sub(start);
        let skip = start.saturating_sub(size);
        if let Some(data) = self.staged.data.get_mut(&cluster) {
            let block = &mut Arc::make_mut(data)[part * BLOCK..(part + 1) * BLOCK];
            block[keep..].fill(0);
            tail.fill(skip, &mut block[keep..]);
            return Ok(());
        }
        let mut block: Block = match keep {
            0 => [0; BLOCK],
            _ => self.data_block(lba)?,
        };
        block[keep..].fill(0);
        tail.fill(skip, &mut block[keep..]);
        self.staged.blocks.insert(lba, Arc::new(block));
        Ok(())
    }

    /// The current content of a block of an existing data cluster.
    fn data_block(&self, lba: u64) -> Result<Block, FatError> {
        match self.staged.blocks.get(&lba) {
            Some(block) => Ok(**block),
            None => self.disk.read(lba),
        }
    }

    /// Stage new clusters until the chain has `need`; returns the first of
    /// them, or 0 when none was needed.
    fn add_clusters(
        &mut self,
        target: &Target,
        tail: &Tail<'_>,
        need: usize,
    ) -> Result<u32, FatError> {
        let cluster_bytes = self.geo.cluster_bytes();
        let zeros = Arc::new(self.cluster_buffer(&[])?);
        let (mut first, mut previous) = (0, 0);
        for index in target.chain.len()..need {
            let cluster = self.alloc_cluster()?;
            let skip = index * cluster_bytes - target.size;
            let content = match skip < tail.data.len() {
                true => {
                    let mut buffer = self.cluster_buffer(&[])?;
                    tail.fill(skip, &mut buffer);
                    Arc::new(buffer)
                }
                false => zeros.clone(),
            };
            self.staged.data.insert(cluster, content);
            match first {
                0 => first = cluster,
                _ => {
                    self.staged.fat_alloc.insert(previous, cluster);
                }
            }
            previous = cluster;
        }
        Ok(first)
    }

    /// The new size is written first, then the chain is ended and the rest
    /// freed.
    fn shrink(&mut self, target: &Target, len: usize) -> Result<(), FatError> {
        let keep = len.div_ceil(self.geo.cluster_bytes());
        let first = match keep {
            0 => 0,
            _ => target.found.entry.cluster(),
        };
        self.repoint(&target.found, first, len as u32)?;
        if let Some(rest) = target.chain.get(keep..).filter(|r| !r.is_empty()) {
            if keep > 0 {
                self.staged.link(target.chain[keep - 1], FAT_EOC_MIN);
            }
            self.staged.fat_free.extend(rest.iter().copied());
            self.staged.fsinfo = true;
        }
        self.staged.shrunk = true;
        Ok(())
    }
}
