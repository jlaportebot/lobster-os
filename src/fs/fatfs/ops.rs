//! The mutating operations. Each stages everything or nothing.

use super::dir::{build_entry_set, build_short_entry, PreparedEntry, DIR_ENTRY_SIZE};
use super::directory::{find, Found};
use super::names::{plan_name, validate};
use super::{FatError, FatVolume};
use alloc::collections::BTreeSet;
use alloc::sync::Arc;
use alloc::vec::Vec;

const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;
const DOT_NAME: &[u8; 11] = b".          ";
const DOTDOT_NAME: &[u8; 11] = b"..         ";
const OFF_ATTR: usize = 11;
const OFF_NT: usize = 12;
/// Creation time, creation date and last access date.
const OFF_CREATED: core::ops::Range<usize> = 13..20;
const OFF_CLUSTER_HIGH: usize = 20;
/// Last write time and date.
const OFF_WRITTEN: core::ops::Range<usize> = 22..26;
const OFF_CLUSTER_LOW: usize = 26;
const OFF_SIZE: usize = 28;

/// Point a raw short entry at a chain.
fn set_chain(raw: &mut [u8], cluster: u32, size: u32) {
    let high = (cluster >> 16) as u16;
    raw[OFF_CLUSTER_HIGH..OFF_CLUSTER_HIGH + 2].copy_from_slice(&high.to_le_bytes());
    raw[OFF_CLUSTER_LOW..OFF_CLUSTER_LOW + 2].copy_from_slice(&(cluster as u16).to_le_bytes());
    raw[OFF_SIZE..OFF_SIZE + 4].copy_from_slice(&size.to_le_bytes());
}

impl FatVolume<'_> {
    /// Run `op`; on error drop what it staged and the FAT cache.
    fn atomically<T>(
        &mut self,
        op: impl FnOnce(&mut Self) -> Result<T, FatError>,
    ) -> Result<T, FatError> {
        if self.read_only.is_some() {
            return Err(FatError::ReadOnly);
        }
        let saved = (self.staged.clone(), self.free_hint);
        let result = op(self);
        if result.is_err() {
            (self.staged, self.free_hint) = saved;
            self.fat.clear();
        }
        result
    }

    /// Create the file at `path`, or replace its content.
    pub fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), FatError> {
        self.atomically(|v| v.write_inner(path, data))
    }

    /// Add `data` to the end of an existing file. The file is copied to a new
    /// chain, so its old content is never touched.
    pub fn append_file(&mut self, path: &str, data: &[u8]) -> Result<(), FatError> {
        self.atomically(|v| {
            let mut content = v.read_file(path)?;
            let total = content.len().checked_add(data.len());
            if total.is_none_or(|t| u32::try_from(t).is_err()) {
                return Err(FatError::FileTooLarge);
            }
            content
                .try_reserve_exact(data.len())
                .map_err(|_| FatError::OutOfMemory)?;
            content.extend_from_slice(data);
            v.write_inner(path, &content)
        })
    }

    /// Cut an existing file to `len` bytes, or extend it with zeros.
    pub fn truncate_file(&mut self, path: &str, len: u32) -> Result<(), FatError> {
        self.atomically(|v| {
            let mut content = v.read_file(path)?;
            let len = len as usize;
            content
                .try_reserve_exact(len.saturating_sub(content.len()))
                .map_err(|_| FatError::OutOfMemory)?;
            content.resize(len, 0);
            v.write_inner(path, &content)
        })
    }

    /// Stage `data` as a new chain; returns its first cluster (0 if empty).
    fn write_chain(&mut self, data: &[u8]) -> Result<u32, FatError> {
        let (mut first, mut previous) = (0, 0);
        for chunk in data.chunks(self.geo.cluster_bytes()) {
            let cluster = self.alloc_cluster()?;
            let buffer = self.cluster_buffer(chunk)?;
            self.staged.data.insert(cluster, Arc::new(buffer));
            if first == 0 {
                first = cluster;
            } else {
                self.staged.fat_alloc.insert(previous, cluster);
            }
            previous = cluster;
        }
        Ok(first)
    }

    fn write_inner(&mut self, path: &str, data: &[u8]) -> Result<(), FatError> {
        let size = u32::try_from(data.len()).map_err(|_| FatError::FileTooLarge)?;
        let (trail, name) = self.parent_of(path)?;
        validate(name)?;
        let parent = trail[trail.len() - 1];
        let entries = self.scan(parent)?;
        match find(&entries, name) {
            Some(old) if old.entry.is_dir() => Err(FatError::IsADirectory),
            Some(old) => {
                let first = self.write_chain(data)?;
                self.repoint(old, first, size)?;
                self.free_chain(old.entry.cluster())
            }
            None => {
                let first = self.write_chain(data)?;
                let set = self.new_set(&entries, name, ATTR_ARCHIVE, first, size)?;
                self.insert_set(parent, &set)
            }
        }
    }

    /// Swap the chain of an existing entry with one block write.
    fn repoint(&mut self, old: &Found, first: u32, size: u32) -> Result<(), FatError> {
        let now = build_short_entry(&old.entry.name, ATTR_ARCHIVE, 0, first, size, &self.now);
        self.patch_slot(old.slot(), |raw| {
            set_chain(raw, first, size);
            raw[OFF_ATTR] |= ATTR_ARCHIVE;
            raw[OFF_WRITTEN].copy_from_slice(&now.bytes[OFF_WRITTEN]);
        })
    }

    /// The entry set for a new name in a directory holding `entries`.
    fn new_set(
        &self,
        entries: &[Found],
        name: &str,
        attr: u8,
        cluster: u32,
        size: u32,
    ) -> Result<Vec<PreparedEntry>, FatError> {
        let taken: BTreeSet<[u8; 11]> = entries.iter().map(|e| e.entry.name).collect();
        let plan = plan_name(name, &taken)?;
        let mut set = build_entry_set(
            name,
            &plan.short,
            attr,
            plan.nt_reserved,
            cluster,
            size,
            &self.now,
        );
        if !plan.needs_long {
            set.drain(..set.len() - 1);
        }
        Ok(set)
    }

    /// Create an empty directory.
    pub fn create_dir(&mut self, path: &str) -> Result<(), FatError> {
        self.atomically(|v| v.create_dir_inner(path))
    }

    fn create_dir_inner(&mut self, path: &str) -> Result<(), FatError> {
        let (trail, name) = self.parent_of(path)?;
        validate(name)?;
        let parent = trail[trail.len() - 1];
        let entries = self.scan(parent)?;
        if find(&entries, name).is_some() {
            return Err(FatError::AlreadyExists);
        }
        let cluster = self.alloc_cluster()?;
        let mut content = self.cluster_buffer(&[])?;
        let dot = build_short_entry(DOT_NAME, ATTR_DIRECTORY, 0, cluster, 0, &self.now);
        let up = self.dotdot_value(parent);
        let dotdot = build_short_entry(DOTDOT_NAME, ATTR_DIRECTORY, 0, up, 0, &self.now);
        content[..DIR_ENTRY_SIZE].copy_from_slice(&dot.bytes);
        content[DIR_ENTRY_SIZE..2 * DIR_ENTRY_SIZE].copy_from_slice(&dotdot.bytes);
        self.staged.data.insert(cluster, Arc::new(content));
        let set = self.new_set(&entries, name, ATTR_DIRECTORY, cluster, 0)?;
        self.insert_set(parent, &set)
    }

    /// What ".." stores for `parent`: 0 stands for the root directory.
    pub(super) fn dotdot_value(&self, parent: u32) -> u32 {
        if parent == self.geo.root_cluster() {
            0
        } else {
            parent
        }
    }

    /// Delete a file or an empty directory.
    pub fn remove(&mut self, path: &str) -> Result<(), FatError> {
        self.atomically(|v| v.remove_inner(path))
    }

    fn remove_inner(&mut self, path: &str) -> Result<(), FatError> {
        let (_, found) = self.lookup(path)?;
        if found.entry.is_dir() {
            let cluster = self.dir_of(&found)?;
            if !self.scan(cluster)?.is_empty() {
                return Err(FatError::DirectoryNotEmpty);
            }
        }
        self.delete_slots(&found.slots)?;
        self.free_chain(found.entry.cluster())
    }

    /// Move a file or directory to a name that is not taken. Attributes and
    /// times are kept.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), FatError> {
        self.atomically(|v| v.rename_inner(from, to))
    }

    /// Like `rename`, but an existing file at `to` is replaced.
    pub fn rename_replace(&mut self, from: &str, to: &str) -> Result<(), FatError> {
        self.atomically(|v| v.replace_inner(from, to))
    }

    fn replace_inner(&mut self, from: &str, to: &str) -> Result<(), FatError> {
        let (_, source) = self.lookup(from)?;
        let target = match self.lookup(to) {
            Ok((_, target)) if target.slot() != source.slot() => target,
            Ok(_) | Err(FatError::NotFound) => return self.rename_inner(from, to),
            Err(error) => return Err(error),
        };
        if target.entry.is_dir() {
            return Err(FatError::IsADirectory);
        }
        if source.entry.is_dir() {
            return Err(FatError::NotADirectory);
        }
        let raw = source.entry.raw;
        self.patch_slot(target.slot(), |slot| {
            slot[OFF_ATTR] = raw[OFF_ATTR];
            slot[OFF_CREATED].copy_from_slice(&raw[OFF_CREATED]);
            slot[OFF_WRITTEN].copy_from_slice(&raw[OFF_WRITTEN]);
            set_chain(slot, source.entry.cluster(), source.entry.file_size);
        })?;
        self.delete_slots(&source.slots)?;
        // After an interrupted rename both names can already share the chain.
        if target.entry.cluster() == source.entry.cluster() {
            return Ok(());
        }
        self.free_chain(target.entry.cluster())
    }

    fn rename_inner(&mut self, from: &str, to: &str) -> Result<(), FatError> {
        let (from_dir, source) = self.lookup(from)?;
        let (trail, name) = self.parent_of(to)?;
        validate(name)?;
        let to_dir = trail[trail.len() - 1];
        let mut entries = self.scan(to_dir)?;
        if let Some(hit) = find(&entries, name) {
            if hit.slot() != source.slot() {
                return Err(FatError::AlreadyExists);
            }
            if hit.name == name {
                return Ok(());
            }
        }
        if source.entry.is_dir() {
            if trail.contains(&self.dir_of(&source)?) {
                return Err(FatError::InvalidName);
            }
            self.check_dotdot_chain(to_dir)?;
        }
        entries.retain(|e| e.slot() != source.slot());
        let set = self.renamed_set(&entries, name, &source)?;
        self.move_entry(from_dir, to_dir, &source, &set)
    }

    /// The source's short entry under a new name.
    fn renamed_set(
        &self,
        entries: &[Found],
        name: &str,
        source: &Found,
    ) -> Result<Vec<PreparedEntry>, FatError> {
        let mut set = self.new_set(entries, name, source.entry.attr, 0, 0)?;
        if let Some(short) = set.last_mut() {
            let nt = short.bytes[OFF_NT];
            short.bytes[OFF_ATTR..].copy_from_slice(&source.entry.raw[OFF_ATTR..]);
            short.bytes[OFF_NT] = nt;
        }
        Ok(set)
    }

    /// Stage the new name before the old one goes, so a cut never loses both.
    fn move_entry(
        &mut self,
        from_dir: u32,
        to_dir: u32,
        source: &Found,
        set: &[PreparedEntry],
    ) -> Result<(), FatError> {
        if from_dir == to_dir && self.replace_in_block(from_dir, &source.slots, set)? {
            return Ok(());
        }
        self.insert_set(to_dir, set)?;
        if source.entry.is_dir() && from_dir != to_dir {
            self.set_dotdot(source.entry.cluster(), to_dir)?;
        }
        self.delete_slots(&source.slots)
    }

    pub(super) fn set_dotdot(&mut self, dir: u32, parent: u32) -> Result<(), FatError> {
        let lba = self.geo.cluster_block(dir);
        let mut image = self.dir_block(lba)?;
        let slot = &mut image[DIR_ENTRY_SIZE..2 * DIR_ENTRY_SIZE];
        if slot[..OFF_ATTR] != DOTDOT_NAME[..] {
            return Err(FatError::Corrupt("directory has no \"..\" entry"));
        }
        let size = 0;
        set_chain(slot, self.dotdot_value(parent), size);
        self.staged.put_dir(lba, image);
        Ok(())
    }

    /// Follow ".." from `dir` towards the root and reject a cycle.
    fn check_dotdot_chain(&mut self, dir: u32) -> Result<(), FatError> {
        let mut seen = BTreeSet::new();
        let mut current = dir;
        while current != self.geo.root_cluster() && self.geo.is_cluster(current) {
            if !seen.insert(current) {
                return Err(FatError::Corrupt("\"..\" entries form a cycle"));
            }
            let image = self.dir_block(self.geo.cluster_block(current))?;
            let slot = &image[DIR_ENTRY_SIZE..2 * DIR_ENTRY_SIZE];
            if slot[..OFF_ATTR] != DOTDOT_NAME[..] {
                break;
            }
            current = super::dir::parse_entry(slot)?.cluster();
        }
        Ok(())
    }
}
