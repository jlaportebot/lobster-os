//! Mounting a volume, resolving paths and reading.

use super::bpb::{parse, FatGeometry};
use super::dir;
use super::directory::{find, Found};
use super::disk::{Disk, BLOCK};
use super::fat::{FatCache, FIRST_DATA_CLUSTER};
use super::path::components;
use super::repair::RepairReport;
use super::staged::Staged;
use super::{FatEntry, FatError, FatTimestamp};
use crate::fs::block_dev::BlockDevice;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// The dirty marks as this mount knows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    Clean,
    Dirty,
    /// Clearing them failed: set them again before the next write.
    Unknown,
}

/// A mounted FAT32 volume together with its staged changes.
///
/// Mutating operations only stage; `flush` writes them. A failed operation
/// stages nothing.
pub struct FatVolume<'d> {
    pub(super) disk: Disk<'d>,
    pub(super) geo: FatGeometry,
    pub(super) fat: FatCache,
    pub(super) staged: Staged,
    pub(super) free_hint: u32,
    pub(super) now: FatTimestamp,
    /// What the dirty marks on disk say.
    pub(super) mark: Mark,
    /// Why nothing may be written, if so.
    pub(super) read_only: Option<&'static str>,
    pub(super) report: RepairReport,
}

impl<'d> FatVolume<'d> {
    /// Mount the volume that starts at block `start_lba` of `dev`.
    ///
    /// A volume that was not unmounted is checked and a cut rename repaired;
    /// see `read_only_reason` and `repair_report`.
    pub fn mount(dev: &'d dyn BlockDevice, start_lba: u64) -> Result<Self, FatError> {
        let dev_blocks = dev
            .total_blocks()
            .checked_sub(start_lba)
            .ok_or(FatError::NotFat32("volume starts past the device"))?;
        let disk = Disk::new(dev, start_lba);
        let geo = parse(&disk.read(0)?, dev_blocks)?;
        let mut volume = FatVolume {
            disk,
            geo,
            fat: FatCache::new(),
            staged: Staged::default(),
            free_hint: FIRST_DATA_CLUSTER,
            now: FatTimestamp::default(),
            mark: Mark::Clean,
            read_only: dev.read_only().then_some("the device is read-only"),
            report: RepairReport::default(),
        };
        volume.recover()?;
        Ok(volume)
    }

    /// Set the time stamped on entries written from now on.
    pub fn set_now(&mut self, now: FatTimestamp) {
        self.now = now;
    }

    /// Write everything and mark the volume cleanly unmounted. Call this
    /// before the volume is dropped; it may be retried after an error.
    pub fn unmount(&mut self) -> Result<(), FatError> {
        self.flush()?;
        if self.mark != Mark::Clean {
            // A failed clear may or may not have reached the card.
            self.mark = Mark::Unknown;
            self.set_marks(false)?;
            self.mark = Mark::Clean;
        }
        Ok(())
    }

    /// Why the volume is read-only, if it is.
    pub fn read_only_reason(&self) -> Option<&'static str> {
        self.read_only
    }

    /// What the check at mount repaired; all zero for a cleanly unmounted one.
    pub fn repair_report(&self) -> RepairReport {
        self.report
    }

    /// The volume label from the BPB.
    pub fn label(&self) -> String {
        let label = self.geo.volume_label();
        let end = label.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
        String::from(String::from_utf8_lossy(&label[..end]).trim_end())
    }

    /// Bytes in one cluster.
    pub fn cluster_size(&self) -> u32 {
        self.geo.cluster_bytes() as u32
    }

    /// The first cluster of the directory entry `found`.
    pub(super) fn dir_of(&self, found: &Found) -> Result<u32, FatError> {
        if !found.entry.is_dir() {
            return Err(FatError::NotADirectory);
        }
        let cluster = found.entry.cluster();
        if !self.geo.is_cluster(cluster) || cluster == self.geo.root_cluster() {
            return Err(FatError::Corrupt("directory entry has a bad cluster"));
        }
        Ok(cluster)
    }

    /// Resolve directory names from the root: the clusters passed through,
    /// root first and the named directory last.
    fn walk_dirs(&mut self, names: &[&str]) -> Result<Vec<u32>, FatError> {
        let mut trail = vec![self.geo.root_cluster()];
        for name in names {
            let entries = self.scan(trail[trail.len() - 1])?;
            let found = find(&entries, name).ok_or(FatError::NotFound)?;
            trail.push(self.dir_of(found)?);
        }
        Ok(trail)
    }

    /// The trail to the directory holding `path`, and the last component.
    pub(super) fn parent_of<'p>(&mut self, path: &'p str) -> Result<(Vec<u32>, &'p str), FatError> {
        let names = components(path)?;
        let (last, parents) = names.split_last().ok_or(FatError::InvalidName)?;
        Ok((self.walk_dirs(parents)?, last))
    }

    /// The existing entry at `path` and the directory holding it.
    pub(super) fn lookup(&mut self, path: &str) -> Result<(u32, Found), FatError> {
        let (trail, name) = self.parent_of(path)?;
        let parent = trail[trail.len() - 1];
        let entries = self.scan(parent)?;
        let found = find(&entries, name).ok_or(FatError::NotFound)?;
        Ok((parent, found.clone()))
    }

    /// First cluster of the directory at `path` (exposed for tests only).
    #[cfg(test)]
    pub(super) fn dir_cluster_of(&mut self, path: &str) -> Result<u32, FatError> {
        let trail = self.walk_dirs(&components(path)?)?;
        Ok(trail[trail.len() - 1])
    }

    /// The entries of the directory at `path`.
    pub fn read_dir(&mut self, path: &str) -> Result<Vec<FatEntry>, FatError> {
        let trail = self.walk_dirs(&components(path)?)?;
        let entries = self.scan(trail[trail.len() - 1])?;
        Ok(entries.iter().map(describe).collect())
    }

    /// Name, kind, size and time of the entry at `path`.
    pub fn stat(&mut self, path: &str) -> Result<FatEntry, FatError> {
        if components(path)?.is_empty() {
            return Ok(FatEntry {
                name: String::new(),
                is_dir: true,
                size: 0,
                modified: FatTimestamp::default(),
            });
        }
        let (_, found) = self.lookup(path)?;
        Ok(describe(&found))
    }

    /// The whole content of the file at `path`.
    pub fn read_file(&mut self, path: &str) -> Result<Vec<u8>, FatError> {
        if components(path)?.is_empty() {
            return Err(FatError::IsADirectory);
        }
        let (_, found) = self.lookup(path)?;
        if found.entry.is_dir() {
            return Err(FatError::IsADirectory);
        }
        self.content(found.entry.cluster(), found.entry.file_size)
    }

    /// Read `size` bytes of the chain at `first`. Nothing is allocated for the
    /// content until the chain is known to hold that much.
    fn content(&mut self, first: u32, size: u32) -> Result<Vec<u8>, FatError> {
        let chain = self.chain(first, self.geo.cluster_count())?;
        let size = size as usize;
        let cluster_bytes = self.geo.cluster_bytes();
        if (chain.len() as u64) * (cluster_bytes as u64) < size as u64 {
            return Err(FatError::Corrupt("file size exceeds its cluster chain"));
        }
        let mut out = Vec::new();
        out.try_reserve_exact(size)
            .map_err(|_| FatError::OutOfMemory)?;
        let mut buffer = self.cluster_buffer(&[])?;
        for cluster in chain.into_iter().take(size.div_ceil(cluster_bytes)) {
            let take = cluster_bytes.min(size - out.len());
            if let Some(data) = self.staged.data.get(&cluster) {
                out.extend_from_slice(&data[..take]);
            } else {
                let block = self.geo.cluster_block(cluster);
                self.disk.read_run(block, &mut buffer)?;
                self.overlay(block, &mut buffer);
                out.extend_from_slice(&buffer[..take]);
            }
        }
        Ok(out)
    }

    /// Put the staged appends over the cluster read from block `first`.
    fn overlay(&self, first: u64, buffer: &mut [u8]) {
        let end = first + (buffer.len() / BLOCK) as u64;
        for (&lba, block) in self.staged.blocks.range(first..end) {
            let at = (lba - first) as usize * BLOCK;
            buffer[at..at + BLOCK].copy_from_slice(&block[..]);
        }
    }

    /// A zero-padded cluster holding `bytes`.
    pub(super) fn cluster_buffer(&self, bytes: &[u8]) -> Result<Vec<u8>, FatError> {
        let size = self.geo.cluster_bytes().max(BLOCK);
        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(size)
            .map_err(|_| FatError::OutOfMemory)?;
        buffer.extend_from_slice(bytes);
        buffer.resize(size, 0);
        Ok(buffer)
    }
}

fn describe(found: &Found) -> FatEntry {
    FatEntry {
        name: found.name.clone(),
        is_dir: found.entry.is_dir(),
        size: found.entry.file_size,
        modified: dir::entry_timestamp(&found.entry),
    }
}
