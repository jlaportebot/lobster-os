//! FAT32 volume: mount, read, write, create, delete, rename.

use super::dir::{build_entry_set, parse_entry, DirEntryView, PreparedEntry, DIR_ENTRY_SIZE};
use super::fat::{
    alloc_cluster, count_free, fat_get, fat_set, first_free, free_chain, walk_chain, FatCache,
    FAT_EOC_MIN, FIRST_DATA_CLUSTER,
};
use super::names::{
    fold, generate_short, is_case_short_name, is_short_name, pack_short, short_case_bits,
    short_display, validate,
};
use super::path::components;
use super::{
    bpb::{parse, FatGeometry},
    FatEntry, FatError, FatTimestamp,
};
use crate::fs::block_dev::BlockDevice;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Location of a directory entry set in the volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SlotLoc {
    cluster: u32,
    index: u32,
    lfn_count: u32,
}

/// An entry found during a directory scan.
#[derive(Clone)]
struct FoundEntry {
    entry: DirEntryView,
    long: Option<String>,
    loc: SlotLoc,
    // Cluster of the directory that contains this entry (its parent).
    dir_cluster: u32,
}

/// Scan a directory and return all valid entries with their locations.
fn scan_dir(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &BTreeMap<u64, Vec<u8>>,
    first_cluster: u32,
) -> Result<Vec<FoundEntry>, FatError> {
    let mut out = Vec::new();
    let chain = walk_chain(dev, geo, start_lba, cache, pending, first_cluster)?;
    // LFN entries may span cluster boundaries, so carry the pending chunks
    // across clusters and only decode them when the short entry follows.
    let mut lfn_chunks: Vec<DirEntryView> = Vec::new();
    'scan: for cluster in chain {
        let sector = geo.cluster_sector(cluster);
        let dev_lba = start_lba + sector * geo.dev_blocks_per_sector() as u64;
        let mut buf = vec![0u8; geo.cluster_bytes()];
        dev.read_blocks(
            dev_lba,
            &mut buf,
            geo.cluster_sectors() * geo.dev_blocks_per_sector(),
        )
        .map_err(|_| FatError::Io)?;
        // Overlay pending sectors
        for i in 0..geo.cluster_sectors() {
            let sec_lba = sector + i as u64;
            if let Some(data) = pending.get(&sec_lba) {
                let off = i * geo.sector_bytes();
                buf[off..off + geo.sector_bytes()].copy_from_slice(data);
            }
        }
        let entries_per_cluster = geo.cluster_bytes() / DIR_ENTRY_SIZE;
        for idx in 0..entries_per_cluster {
            let off = idx * DIR_ENTRY_SIZE;
            let raw = &buf[off..off + DIR_ENTRY_SIZE];
            if raw[0] == 0x00 {
                // End of directory: a first byte of 0x00 means this and every
                // later entry is free, so stop scanning entirely.
                break 'scan;
            }
            let entry = parse_entry(raw).expect("parse");
            if entry.is_deleted() {
                lfn_chunks.clear();
                continue;
            }
            if entry.is_lfn() {
                lfn_chunks.push(entry);
                continue;
            }
            // Regular entry (file, dir, or volume label)
            let mut lfn_count = 0u32;
            let long = if !lfn_chunks.is_empty() {
                let short_cksum = super::dir::lfn_checksum(&entry.name);
                let mut chunks = Vec::new();
                for lfn in lfn_chunks.iter() {
                    if let Some(chunk) = super::dir::parse_lfn(&lfn.raw) {
                        chunks.push(chunk);
                    }
                }
                let decoded = super::dir::decode_lfn(&chunks, short_cksum);
                lfn_count = lfn_chunks.len() as u32;
                lfn_chunks.clear();
                decoded
            } else {
                None
            };
            if entry.is_volume_label() || entry.is_dot() {
                // skipped from listings and lookups
            } else if entry.is_file() || entry.is_dir() {
                out.push(FoundEntry {
                    entry,
                    long,
                    loc: SlotLoc {
                        cluster,
                        index: idx as u32,
                        lfn_count,
                    },
                    dir_cluster: first_cluster,
                });
            }
        }
    }
    Ok(out)
}

/// Find an entry by case-insensitive name in a directory.
fn find_entry<'a>(entries: &'a [FoundEntry], name: &str) -> Option<&'a FoundEntry> {
    let folded = fold(name);
    entries
        .iter()
        .find(|e| fold(&e.entry.display_name(e.long.as_deref())) == folded)
}

/// Read a full directory cluster (with pending overlay) into a buffer.
#[allow(clippy::too_many_arguments)]
fn read_dir_cluster(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    _cache: &FatCache,
    pending: &BTreeMap<u64, Vec<u8>>,
    cluster: u32,
    out: &mut [u8],
) -> Result<(), FatError> {
    let sector = geo.cluster_sector(cluster);
    let dev_lba = start_lba + sector * geo.dev_blocks_per_sector() as u64;
    dev.read_blocks(
        dev_lba,
        out,
        geo.cluster_sectors() * geo.dev_blocks_per_sector(),
    )
    .map_err(|_| FatError::Io)?;
    for i in 0..geo.cluster_sectors() {
        let sec_lba = sector + i as u64;
        if let Some(data) = pending.get(&sec_lba) {
            let off = i * geo.sector_bytes();
            out[off..off + geo.sector_bytes()].copy_from_slice(data);
        }
    }
    Ok(())
}

/// Write a full directory cluster (with pending overlay) from a buffer.
#[allow(clippy::too_many_arguments)]
fn write_dir_cluster(
    _dev: &dyn BlockDevice,
    geo: &FatGeometry,
    _start_lba: u64,
    _cache: &FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    cluster: u32,
    data: &[u8],
) -> Result<(), FatError> {
    let sector = geo.cluster_sector(cluster);
    for i in 0..geo.cluster_sectors() {
        let sec_lba = sector + i as u64;
        let off = i * geo.sector_bytes();
        let mut sector_data = vec![0u8; geo.sector_bytes()];
        sector_data.copy_from_slice(&data[off..off + geo.sector_bytes()]);
        pending.insert(sec_lba, sector_data);
    }
    Ok(())
}

/// Find a free run of `slots` entries in a directory, growing if needed.
///
/// The free run may span a cluster boundary. When the run reaches the end of
/// the chain a fresh cluster is appended, zeroed, and linked, and the run
/// continues into it. Before handing out a run that starts after `0x00` slots
/// in its cluster, those `0x00` slots are rewritten to `0xE5` so a reader
/// that stops at the first `0x00` still reaches the entries we are about to
/// write (a FAT directory must never have a used entry after a `0x00`).
fn find_dir_slot(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    dir_cluster: u32,
    slots: u32,
) -> Result<SlotLoc, FatError> {
    let mut chain = walk_chain(dev, geo, start_lba, cache, pending, dir_cluster)?;
    let mut buffer = vec![0u8; geo.cluster_bytes()];
    let entries_per_cluster = geo.cluster_bytes() / DIR_ENTRY_SIZE;
    let mut free_run: u32 = 0;
    let mut run_start: Option<(u32, u32)> = None; // (cluster, index)
    let mut cluster_pos: usize = 0;
    while let Some(cluster) = chain.get(cluster_pos).copied() {
        read_dir_cluster(dev, geo, start_lba, cache, pending, cluster, &mut buffer)?;
        for idx in 0..entries_per_cluster {
            let off = idx * DIR_ENTRY_SIZE;
            let first_byte = buffer[off];
            if first_byte == 0x00 || first_byte == 0xE5 {
                if free_run == 0 {
                    run_start = Some((cluster, idx as u32));
                }
                free_run += 1;
                if free_run >= slots {
                    let (start_cluster, start_idx) = run_start.expect("a run start is recorded");
                    // Make sure the buffer holds the start cluster so we can
                    // rewrite any preceding 0x00 slots to 0xE5.
                    read_dir_cluster(
                        dev,
                        geo,
                        start_lba,
                        cache,
                        pending,
                        start_cluster,
                        &mut buffer,
                    )?;
                    for j in 0..start_idx as usize {
                        let jo = j * DIR_ENTRY_SIZE;
                        if buffer[jo] == 0x00 {
                            buffer[jo] = 0xE5;
                        }
                    }
                    write_dir_cluster(dev, geo, start_lba, cache, pending, start_cluster, &buffer)?;
                    return Ok(SlotLoc {
                        cluster: start_cluster,
                        index: start_idx,
                        lfn_count: 0, // not used for writes
                    });
                }
            } else {
                free_run = 0;
                run_start = None;
            }
        }
        cluster_pos += 1;
        if cluster_pos == chain.len() {
            // End of chain reached without a complete run: append a fresh,
            // zeroed cluster and keep scanning into it so the run can span.
            let last = *chain.last().expect("dir chain non-empty");
            let new = alloc_cluster(dev, geo, start_lba, cache, pending, &mut 2)?;
            fat_set(dev, geo, start_lba, cache, pending, last, new)?;
            fat_set(dev, geo, start_lba, cache, pending, new, FAT_EOC_MIN)?;
            let zero = vec![0u8; geo.cluster_bytes()];
            write_dir_cluster(dev, geo, start_lba, cache, pending, new, &zero)?;
            chain.push(new);
        }
    }
    Err(FatError::Corrupt(
        "directory chain exhausted without free slots",
    ))
}

/// Stage an entry set, writing across cluster boundaries when the run spans
/// more than one cluster.
fn stage_entry_set(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    loc: SlotLoc,
    set: &[PreparedEntry],
) -> Result<(), FatError> {
    let mut buf = vec![0u8; geo.cluster_bytes()];
    let mut entry = 0usize;
    let mut cluster = loc.cluster;
    let mut off = loc.index as usize * DIR_ENTRY_SIZE;
    while entry < set.len() {
        read_dir_cluster(dev, geo, start_lba, cache, pending, cluster, &mut buf)?;
        let entries_per_cluster = geo.cluster_bytes() / DIR_ENTRY_SIZE;
        let slot = off / DIR_ENTRY_SIZE;
        let space = entries_per_cluster - slot;
        let to_write = set.len().min(entry + space) - entry;
        for i in 0..to_write {
            let o = off + i * DIR_ENTRY_SIZE;
            buf[o..o + DIR_ENTRY_SIZE].copy_from_slice(&set[entry + i].bytes);
        }
        write_dir_cluster(dev, geo, start_lba, cache, pending, cluster, &buf)?;
        entry += to_write;
        if entry == set.len() {
            break;
        }
        off = 0;
        cluster = fat_get(dev, geo, start_lba, cache, pending, cluster)?;
    }
    Ok(())
}
fn resolve_parent<'d>(vol: &mut FatVolume<'d>, path: &str) -> Result<u32, FatError> {
    let comps = components(path)?;
    if comps.is_empty() {
        return Err(FatError::InvalidName);
    }
    let mut dir = vol.geo.root_cluster();
    for comp in &comps[..comps.len() - 1] {
        let entries = scan_dir(
            vol.dev,
            &vol.geo,
            vol.start_lba,
            &mut vol.fat,
            &vol.pending,
            dir,
        )?;
        let found = find_entry(&entries, comp).ok_or(FatError::NotFound)?;
        if !found.entry.is_dir() {
            return Err(FatError::NotADirectory);
        }
        dir = found.entry.cluster();
    }
    Ok(dir)
}

/// Resolve an existing entry at `path`.
fn resolve_existing<'d>(vol: &mut FatVolume<'d>, path: &str) -> Result<FoundEntry, FatError> {
    let comps = components(path)?;
    if comps.is_empty() {
        return Err(FatError::InvalidName);
    }
    let mut dir = vol.geo.root_cluster();
    for comp in &comps[..comps.len() - 1] {
        let entries = scan_dir(
            vol.dev,
            &vol.geo,
            vol.start_lba,
            &mut vol.fat,
            &vol.pending,
            dir,
        )?;
        let found = find_entry(&entries, comp).ok_or(FatError::NotFound)?;
        if !found.entry.is_dir() {
            return Err(FatError::NotADirectory);
        }
        dir = found.entry.cluster();
    }
    let entries = scan_dir(
        vol.dev,
        &vol.geo,
        vol.start_lba,
        &mut vol.fat,
        &vol.pending,
        dir,
    )?;
    find_entry(&entries, &comps[comps.len() - 1])
        .cloned()
        .ok_or(FatError::NotFound)
}

/// Check whether a name is already taken in a directory (short or long).
fn name_taken(entries: &[FoundEntry], name: &str) -> bool {
    find_entry(entries, name).is_some()
}

/// Stage a deletion (mark 0xE5) for an entry set.
///
/// Marks the short entry at `loc.index` and the `lfn_count` LFN entries
/// immediately preceding it. The run may span a cluster boundary: LFN entries
/// that fall before index 0 of `loc.cluster` live at the end of the previous
/// cluster in the directory's chain, so they are marked there too. This keeps
/// a deleted long name from leaving orphaned LFN parts behind.
fn stage_delete(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    dir_cluster: u32,
    loc: SlotLoc,
    lfn_count: u32,
) -> Result<(), FatError> {
    let entries_per_cluster = geo.cluster_bytes() / DIR_ENTRY_SIZE;
    let chain = walk_chain(dev, geo, start_lba, cache, pending, dir_cluster)?;
    let pos = chain
        .iter()
        .position(|&c| c == loc.cluster)
        .ok_or(FatError::Corrupt("directory cluster not in its own chain"))?;
    // Mark entries in loc.cluster: indices [start_in_loc .. loc.index].
    let start_in_loc = loc.index.saturating_sub(lfn_count) as usize;
    mark_range(
        dev,
        geo,
        start_lba,
        cache,
        pending,
        loc.cluster,
        start_in_loc,
        loc.index as usize,
    )?;
    // Any remaining LFN entries sit at the end of the previous cluster.
    if loc.index < lfn_count {
        if pos == 0 {
            return Err(FatError::Corrupt("LFN entries precede the directory start"));
        }
        let remaining = lfn_count - loc.index;
        let prev = chain[pos - 1];
        let start_prev = entries_per_cluster - remaining as usize;
        mark_range(
            dev,
            geo,
            start_lba,
            cache,
            pending,
            prev,
            start_prev,
            entries_per_cluster - 1,
        )?;
    }
    Ok(())
}

/// Mark entry slots `[first ..= last]` (inclusive) of one cluster as 0xE5.
fn mark_range(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    cluster: u32,
    first: usize,
    last: usize,
) -> Result<(), FatError> {
    let mut buf = vec![0u8; geo.cluster_bytes()];
    read_dir_cluster(dev, geo, start_lba, cache, pending, cluster, &mut buf)?;
    for idx in first..=last {
        buf[idx * DIR_ENTRY_SIZE] = 0xE5;
    }
    write_dir_cluster(dev, geo, start_lba, cache, pending, cluster, &buf)
}

/// Cluster number a ".." entry stores for `parent`: 0 when the parent is the root
/// directory (FAT spec: the ".." of a root child holds 0, never `BPB_RootClus`).
fn dotdot_cluster(geo: &FatGeometry, parent: u32) -> u32 {
    if parent == geo.root_cluster() {
        0
    } else {
        parent
    }
}

/// Create "." and ".." entries in a newly allocated directory cluster.
fn init_new_dir(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    own_cluster: u32,
    parent_cluster: u32,
    ts: &FatTimestamp,
) -> Result<(), FatError> {
    let dot = super::dir::build_short_entry(b".          ", 0x10, 0, own_cluster, 0, ts);
    let dotdot = super::dir::build_short_entry(
        b"..         ",
        0x10,
        0,
        dotdot_cluster(geo, parent_cluster),
        0,
        ts,
    );
    let mut buffer = vec![0u8; geo.cluster_bytes()];
    buffer[0..DIR_ENTRY_SIZE].copy_from_slice(&dot.bytes);
    buffer[DIR_ENTRY_SIZE..2 * DIR_ENTRY_SIZE].copy_from_slice(&dotdot.bytes);
    write_dir_cluster(dev, geo, start_lba, cache, pending, own_cluster, &buffer)
}

/// Update the ".." entry of a directory cluster to point to `new_parent`.
fn update_dotdot(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    dir_cluster: u32,
    new_parent: u32,
    ts: &FatTimestamp,
) -> Result<(), FatError> {
    let mut buffer = vec![0u8; geo.cluster_bytes()];
    read_dir_cluster(
        dev,
        geo,
        start_lba,
        cache,
        pending,
        dir_cluster,
        &mut buffer,
    )?;
    // ".." is the second entry (index 1)
    let entry = super::dir::build_short_entry(
        b"..         ",
        0x10,
        0,
        dotdot_cluster(geo, new_parent),
        0,
        ts,
    );
    buffer[DIR_ENTRY_SIZE..2 * DIR_ENTRY_SIZE].copy_from_slice(&entry.bytes);
    write_dir_cluster(dev, geo, start_lba, cache, pending, dir_cluster, &buffer)
}

/// Read the entire file data for a cluster chain.
fn read_file_data(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    _cache: &FatCache,
    pending: &BTreeMap<u64, Vec<u8>>,
    chain: &[u32],
    size: u32,
) -> Result<Vec<u8>, FatError> {
    let mut out = Vec::with_capacity(size as usize);
    for &cluster in chain {
        let sector = geo.cluster_sector(cluster);
        let dev_lba = start_lba + sector * geo.dev_blocks_per_sector() as u64;
        let mut buf = vec![0u8; geo.cluster_bytes()];
        dev.read_blocks(
            dev_lba,
            &mut buf,
            geo.cluster_sectors() * geo.dev_blocks_per_sector(),
        )
        .map_err(|_| FatError::Io)?;
        for i in 0..geo.cluster_sectors() {
            let sec_lba = sector + i as u64;
            if let Some(data) = pending.get(&sec_lba) {
                let off = i * geo.sector_bytes();
                buf[off..off + geo.sector_bytes()].copy_from_slice(data);
            }
        }
        out.extend_from_slice(&buf);
    }
    out.truncate(size as usize);
    Ok(out)
}

/// Write `data` to a new cluster chain, returning the first cluster.
fn write_file_data(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    data: &[u8],
    hint: &mut u32,
) -> Result<u32, FatError> {
    if data.is_empty() {
        return Ok(0);
    }
    let mut remaining = data;
    let mut first = 0;
    let mut prev = 0;
    while !remaining.is_empty() {
        let clus = alloc_cluster(dev, geo, start_lba, cache, pending, hint)?;
        if first == 0 {
            first = clus;
        } else {
            fat_set(dev, geo, start_lba, cache, pending, prev, clus)?;
        }
        let sector = geo.cluster_sector(clus);
        let to_write = remaining.len().min(geo.cluster_bytes());
        let mut buf = vec![0u8; geo.cluster_bytes()];
        buf[..to_write].copy_from_slice(&remaining[..to_write]);
        for i in 0..geo.cluster_sectors() {
            let sec_lba = sector + i as u64;
            let off = i * geo.sector_bytes();
            let chunk = &buf[off..off + geo.sector_bytes()];
            if chunk.iter().any(|&b| b != 0) {
                pending.insert(sec_lba, chunk.to_vec());
            }
        }
        remaining = &remaining[to_write..];
        prev = clus;
    }
    fat_set(dev, geo, start_lba, cache, pending, prev, FAT_EOC_MIN)?;
    Ok(first)
}

/// A mounted FAT32 volume together with its write staging area.
///
/// Sector writes are staged in `pending` (vol-sector index -> payload) and
/// only reach the device from `flush`, so a failed operation leaves the
/// volume unchanged.
pub struct FatVolume<'d> {
    pub(super) dev: &'d dyn BlockDevice,
    pub(super) geo: FatGeometry,
    pub(super) fat: FatCache,
    pub(super) pending: BTreeMap<u64, Vec<u8>>,
    free_hint: u32,
    now: FatTimestamp,
    pub(super) start_lba: u64,
}

/// Main FatVolume implementation.
impl<'d> FatVolume<'d> {
    pub fn mount(dev: &'d dyn BlockDevice, start_lba: u64) -> Result<Self, FatError> {
        let dev_blocks = dev.total_blocks();
        let mut boot = [0u8; 512];
        dev.read_block(start_lba, &mut boot)
            .map_err(|_| FatError::Io)?;
        let geo = parse(&boot, dev_blocks - start_lba)?;
        let fat = FatCache::new(geo.sector_bytes());
        Ok(FatVolume {
            dev,
            geo,
            fat,
            pending: BTreeMap::new(),
            free_hint: 2,
            now: FatTimestamp::default(),
            start_lba,
        })
    }

    pub fn set_now(&mut self, now: FatTimestamp) {
        self.now = now;
    }

    pub fn label(&self) -> String {
        let label = self.geo.volume_label();
        let end = label.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
        let lossy = String::from_utf8_lossy(&label[..end]);
        String::from(lossy.trim_end())
    }

    pub fn cluster_size(&self) -> u32 {
        self.geo.cluster_bytes() as u32
    }

    pub fn read_dir(&mut self, path: &str) -> Result<Vec<FatEntry>, FatError> {
        let comps = components(path)?;
        let mut dir = self.geo.root_cluster();
        for comp in comps {
            let entries = scan_dir(
                self.dev,
                &self.geo,
                self.start_lba,
                &mut self.fat,
                &self.pending,
                dir,
            )?;
            let found = find_entry(&entries, comp).ok_or(FatError::NotFound)?;
            if !found.entry.is_dir() {
                return Err(FatError::NotADirectory);
            }
            dir = found.entry.cluster();
        }
        let entries = scan_dir(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &self.pending,
            dir,
        )?;
        Ok(entries
            .into_iter()
            .map(|e| FatEntry {
                name: e.entry.display_name(e.long.as_deref()),
                is_dir: e.entry.is_dir(),
                size: e.entry.file_size,
                modified: super::dir::entry_timestamp(&e.entry),
            })
            .collect())
    }

    pub fn stat(&mut self, path: &str) -> Result<FatEntry, FatError> {
        let comps = components(path)?;
        if comps.is_empty() {
            return Ok(FatEntry {
                name: String::new(),
                is_dir: true,
                size: 0,
                modified: FatTimestamp::default(),
            });
        }
        let mut dir = self.geo.root_cluster();
        for comp in &comps[..comps.len() - 1] {
            let entries = scan_dir(
                self.dev,
                &self.geo,
                self.start_lba,
                &mut self.fat,
                &self.pending,
                dir,
            )?;
            let found = find_entry(&entries, comp).ok_or(FatError::NotFound)?;
            if !found.entry.is_dir() {
                return Err(FatError::NotADirectory);
            }
            dir = found.entry.cluster();
        }
        let entries = scan_dir(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &self.pending,
            dir,
        )?;
        let found = find_entry(&entries, &comps[comps.len() - 1]).ok_or(FatError::NotFound)?;
        Ok(FatEntry {
            name: found.entry.display_name(found.long.as_deref()),
            is_dir: found.entry.is_dir(),
            size: found.entry.file_size,
            modified: super::dir::entry_timestamp(&found.entry),
        })
    }

    /// First cluster of the directory at `path` (exposed for tests only).
    pub(super) fn dir_cluster_of(&mut self, path: &str) -> Result<u32, FatError> {
        let comps = components(path)?;
        if comps.is_empty() {
            return Ok(self.geo.root_cluster());
        }
        let mut dir = self.geo.root_cluster();
        for comp in &comps {
            let entries = scan_dir(
                self.dev,
                &self.geo,
                self.start_lba,
                &mut self.fat,
                &self.pending,
                dir,
            )?;
            let found = find_entry(&entries, comp).ok_or(FatError::NotFound)?;
            if !found.entry.is_dir() {
                return Err(FatError::NotADirectory);
            }
            dir = found.entry.cluster();
        }
        Ok(dir)
    }

    pub fn read_file(&mut self, path: &str) -> Result<Vec<u8>, FatError> {
        let comps = components(path)?;
        if comps.is_empty() {
            return Err(FatError::IsADirectory);
        }
        let entry = self.resolve_existing(path)?;
        if entry.entry.is_dir() {
            return Err(FatError::IsADirectory);
        }
        let chain = walk_chain(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &self.pending,
            entry.entry.cluster(),
        )?;
        read_file_data(
            self.dev,
            &self.geo,
            self.start_lba,
            &self.fat,
            &self.pending,
            &chain,
            entry.entry.file_size,
        )
    }

    pub fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), FatError> {
        let comps = components(path)?;
        if comps.is_empty() {
            return Err(FatError::InvalidName);
        }
        let name = comps[comps.len() - 1];
        validate(name)?;
        let parent = resolve_parent(self, path)?;
        let entries = scan_dir(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &self.pending,
            parent,
        )?;
        let taken = name_taken(&entries, name);
        let mut existing_idx = None;
        if taken {
            let found = find_entry(&entries, name).unwrap();
            if found.entry.is_dir() {
                return Err(FatError::IsADirectory);
            }
            existing_idx = Some(found.loc);
        }
        // Determine the short name and whether we need LFN. All-lowercase or
        // all-uppercase 8.3 names are stored as a short entry with NT case
        // bits instead of LFN entries, so they round-trip with their original
        // case (mtools/Linux do the same).
        let (short_display, nt_reserved) = if is_case_short_name(name) {
            (name.to_uppercase(), short_case_bits(name))
        } else if is_short_name(name) {
            (String::from(name), 0)
        } else {
            let taken_short = |n: &str| entries.iter().any(|e| short_display(&e.entry.name) == n);
            (generate_short(name, &taken_short), 0)
        };
        let short = pack_short(&short_display).expect("pack");
        let attr = 0x20;
        // Write new file data
        let first = write_file_data(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &mut self.pending,
            data,
            &mut self.free_hint,
        )?;
        // Build and stage entry set
        let set = build_entry_set(
            name,
            &short,
            attr,
            nt_reserved,
            first,
            data.len() as u32,
            &self.now,
        );
        if let Some(loc) = existing_idx {
            // Overwrite: free the old chain and its entry set, then re-add.
            free_chain(
                self.dev,
                &self.geo,
                self.start_lba,
                &mut self.fat,
                &mut self.pending,
                entries
                    .iter()
                    .find(|e| e.loc == loc)
                    .map(|e| e.entry.cluster())
                    .unwrap_or(0),
            )?;
            stage_delete(
                self.dev,
                &self.geo,
                self.start_lba,
                &mut self.fat,
                &mut self.pending,
                parent,
                loc,
                loc.lfn_count,
            )?;
        }
        let slot = find_dir_slot(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &mut self.pending,
            parent,
            set.len() as u32,
        )?;
        stage_entry_set(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &mut self.pending,
            slot,
            &set,
        )?;
        Ok(())
    }

    pub fn create_dir(&mut self, path: &str) -> Result<(), FatError> {
        let comps = components(path)?;
        if comps.is_empty() {
            return Err(FatError::InvalidName);
        }
        let name = comps[comps.len() - 1];
        validate(name)?;
        let parent = resolve_parent(self, path)?;
        let entries = scan_dir(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &self.pending,
            parent,
        )?;
        if name_taken(&entries, name) {
            return Err(FatError::AlreadyExists);
        }
        // Allocate a cluster for the new directory
        let clus = alloc_cluster(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &mut self.pending,
            &mut self.free_hint,
        )?;
        // Initialize "." and ".."
        init_new_dir(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &mut self.pending,
            clus,
            parent,
            &self.now,
        )?;
        // Determine short name. All-lowercase/all-uppercase 8.3 dir names use
        // NT case bits so they round-trip with their original case.
        let (short_display, nt_reserved) = if is_case_short_name(name) {
            (name.to_uppercase(), short_case_bits(name))
        } else if is_short_name(name) {
            (String::from(name), 0)
        } else {
            let taken_short = |n: &str| entries.iter().any(|e| short_display(&e.entry.name) == n);
            (generate_short(name, &taken_short), 0)
        };
        let short = pack_short(&short_display).expect("pack");
        let set = build_entry_set(name, &short, 0x10, nt_reserved, clus, 0, &self.now);
        let loc = find_dir_slot(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &mut self.pending,
            parent,
            set.len() as u32,
        )?;
        stage_entry_set(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &mut self.pending,
            loc,
            &set,
        )?;
        Ok(())
    }

    pub fn remove(&mut self, path: &str) -> Result<(), FatError> {
        let entry = self.resolve_existing(path)?;
        if entry.entry.is_dir() {
            // Check if empty
            let entries = scan_dir(
                self.dev,
                &self.geo,
                self.start_lba,
                &mut self.fat,
                &self.pending,
                entry.entry.cluster(),
            )?;
            if !entries.is_empty() {
                return Err(FatError::DirectoryNotEmpty);
            }
        }
        // Free the cluster chain
        free_chain(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &mut self.pending,
            entry.entry.cluster(),
        )?;
        // Mark directory entry set as deleted
        stage_delete(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &mut self.pending,
            entry.dir_cluster,
            entry.loc,
            entry.loc.lfn_count,
        )?;
        Ok(())
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), FatError> {
        let src = self.resolve_existing(from)?;
        // Check target doesn't exist
        let to_comps = components(to)?;
        if to_comps.is_empty() {
            return Err(FatError::InvalidName);
        }
        let to_name = to_comps[to_comps.len() - 1];
        validate(to_name)?;
        let to_parent = resolve_parent(self, to)?;
        let to_entries = scan_dir(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &self.pending,
            to_parent,
        )?;
        if name_taken(&to_entries, to_name) {
            return Err(FatError::AlreadyExists);
        }
        // Refuse to move a directory into its own subtree
        if src.entry.is_dir() && self.is_descendant_of(to_parent, src.entry.cluster())? {
            return Err(FatError::InvalidName);
        }
        // If same parent and just renaming
        if src.loc.cluster == to_parent {
            // Build new entry set with new name
            let (short_display, nt_reserved) = if is_case_short_name(to_name) {
                (to_name.to_uppercase(), short_case_bits(to_name))
            } else if is_short_name(to_name) {
                (String::from(to_name), 0)
            } else {
                let taken_short =
                    |n: &str| to_entries.iter().any(|e| short_display(&e.entry.name) == n);
                (generate_short(to_name, &taken_short), 0)
            };
            let short = pack_short(&short_display).expect("pack");
            let attr = if src.entry.is_dir() { 0x10 } else { 0x20 };
            let set = build_entry_set(
                to_name,
                &short,
                attr,
                nt_reserved,
                src.entry.cluster(),
                src.entry.file_size,
                &self.now,
            );
            stage_delete(
                self.dev,
                &self.geo,
                self.start_lba,
                &mut self.fat,
                &mut self.pending,
                src.dir_cluster,
                src.loc,
                src.loc.lfn_count,
            )?;
            let loc = find_dir_slot(
                self.dev,
                &self.geo,
                self.start_lba,
                &mut self.fat,
                &mut self.pending,
                to_parent,
                set.len() as u32,
            )?;
            stage_entry_set(
                self.dev,
                &self.geo,
                self.start_lba,
                &mut self.fat,
                &mut self.pending,
                loc,
                &set,
            )?;
        } else {
            // Move to different parent
            let (short_display, nt_reserved) = if is_case_short_name(to_name) {
                (to_name.to_uppercase(), short_case_bits(to_name))
            } else if is_short_name(to_name) {
                (String::from(to_name), 0)
            } else {
                let taken_short =
                    |n: &str| to_entries.iter().any(|e| short_display(&e.entry.name) == n);
                (generate_short(to_name, &taken_short), 0)
            };
            let short = pack_short(&short_display).expect("pack");
            let attr = if src.entry.is_dir() { 0x10 } else { 0x20 };
            let set = build_entry_set(
                to_name,
                &short,
                attr,
                nt_reserved,
                src.entry.cluster(),
                src.entry.file_size,
                &self.now,
            );
            // Delete from source
            stage_delete(
                self.dev,
                &self.geo,
                self.start_lba,
                &mut self.fat,
                &mut self.pending,
                src.dir_cluster,
                src.loc,
                src.loc.lfn_count,
            )?;
            // Insert into destination
            let loc = find_dir_slot(
                self.dev,
                &self.geo,
                self.start_lba,
                &mut self.fat,
                &mut self.pending,
                to_parent,
                set.len() as u32,
            )?;
            stage_entry_set(
                self.dev,
                &self.geo,
                self.start_lba,
                &mut self.fat,
                &mut self.pending,
                loc,
                &set,
            )?;
            // If it's a directory, update its ".." entry
            if src.entry.is_dir() {
                update_dotdot(
                    self.dev,
                    &self.geo,
                    self.start_lba,
                    &mut self.fat,
                    &mut self.pending,
                    src.entry.cluster(),
                    to_parent,
                    &self.now,
                )?;
            }
        }
        Ok(())
    }

    pub fn free_clusters(&mut self) -> Result<u32, FatError> {
        count_free(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &self.pending,
        )
    }

    pub fn flush(&mut self) -> Result<(), FatError> {
        // The FAT cache is pure read-through; all FAT writes already live in
        // `pending`, so nothing needs staging here.
        // Update FSInfo
        let free = count_free(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &self.pending,
        )?;
        let next = first_free(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &self.pending,
        )?;
        let mut fsinfo = [0u8; 512];
        self.dev
            .read_block(
                self.start_lba + self.geo.fs_info_sector() as u64,
                &mut fsinfo,
            )
            .map_err(|_| FatError::Io)?;
        fsinfo[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
        fsinfo[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
        fsinfo[488..492].copy_from_slice(&free.to_le_bytes());
        fsinfo[492..496].copy_from_slice(&next.to_le_bytes());
        fsinfo[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());
        self.pending
            .insert(self.geo.fs_info_sector() as u64, fsinfo.to_vec());
        // Write all pending sectors to the device (both FAT copies)
        let staged = core::mem::take(&mut self.pending);
        for (lba, data) in staged {
            // Check if this is a FAT sector
            if lba >= self.geo.fat_start()
                && lba < self.geo.fat_start() + self.geo.fat_sectors() as u64
            {
                // Write to all FAT copies
                for copy in 0..self.geo.fat_copies() {
                    let copy_lba = lba + copy as u64 * self.geo.fat_sectors() as u64;
                    let dev_lba =
                        self.start_lba + copy_lba * self.geo.dev_blocks_per_sector() as u64;
                    self.dev
                        .write_blocks(dev_lba, &data, self.geo.dev_blocks_per_sector())
                        .map_err(|_| FatError::Io)?;
                }
            } else {
                let dev_lba = self.start_lba + lba * self.geo.dev_blocks_per_sector() as u64;
                self.dev
                    .write_blocks(dev_lba, &data, self.geo.dev_blocks_per_sector())
                    .map_err(|_| FatError::Io)?;
            }
        }
        self.fat.clear();
        Ok(())
    }

    fn resolve_existing(&mut self, path: &str) -> Result<FoundEntry, FatError> {
        resolve_existing(self, path)
    }

    /// Parent cluster of a directory read from its `..` entry (0 -> root).
    fn parent_cluster(&mut self, dir: u32) -> Result<u32, FatError> {
        let mut buffer = vec![0u8; self.geo.cluster_bytes()];
        read_dir_cluster(
            self.dev,
            &self.geo,
            self.start_lba,
            &self.fat,
            &self.pending,
            dir,
            &mut buffer,
        )?;
        parse_entry(&buffer[DIR_ENTRY_SIZE..2 * DIR_ENTRY_SIZE])
            .ok()
            .map(|e| e.cluster())
            .filter(|c| *c >= FIRST_DATA_CLUSTER)
            .map_or(Ok(self.geo.root_cluster()), Ok)
    }

    /// True when `cluster` is `ancestor` itself or lies below it.
    fn is_descendant_of(&mut self, cluster: u32, ancestor: u32) -> Result<bool, FatError> {
        let root = self.geo.root_cluster();
        let mut current = cluster;
        while current != root {
            if current == ancestor {
                return Ok(true);
            }
            current = self.parent_cluster(current)?;
        }
        Ok(false)
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::fs::block_dev::BlockError;
    use crate::fs::fatfs::tests_support::formatted_image;
    use core::cell::RefCell;

    /// In-memory block device over one image.
    struct MockDev(RefCell<Vec<u8>>);

    impl BlockDevice for MockDev {
        fn read_block(&self, block: u64, buf: &mut [u8; 512]) -> Result<(), BlockError> {
            let data = self.0.borrow();
            let start = block as usize * 512;
            let slice = data
                .get(start..start + 512)
                .ok_or(BlockError::InvalidBlock)?;
            buf.copy_from_slice(slice);
            Ok(())
        }

        fn write_block(&self, block: u64, buf: &[u8; 512]) -> Result<(), BlockError> {
            let mut data = self.0.borrow_mut();
            let start = block as usize * 512;
            let slice = data
                .get_mut(start..start + 512)
                .ok_or(BlockError::InvalidBlock)?;
            slice.copy_from_slice(buf);
            Ok(())
        }

        fn block_size(&self) -> usize {
            512
        }

        fn total_blocks(&self) -> u64 {
            self.0.borrow().len() as u64 / 512
        }

        fn name(&self) -> &str {
            "mock"
        }
    }

    #[test]
    fn mount_reads_label() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let image_clone;
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("mount");
            assert_eq!(vol.label(), "LOBSTER");
        }
        image_clone = 1;
        assert_eq!(image_clone, 1);
    }

    #[test]
    fn stat_root() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        let entry = vol.stat("/").expect("stat root");
        assert!(entry.is_dir);
        assert_eq!(entry.name, "");
    }

    #[test]
    fn read_dir_root() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        let entries = vol.read_dir("/").expect("read_dir");
        assert!(entries.is_empty());
    }

    #[test]
    fn create_and_read_file() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.write_file("/test.txt", b"hello").expect("write");
        let data = vol.read_file("/test.txt").expect("read");
        assert_eq!(&data, b"hello");
    }

    #[test]
    fn create_dir_and_list() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.create_dir("/sub").expect("mkdir");
        let entries = vol.read_dir("/").expect("read_dir");
        assert!(entries.iter().any(|e| e.name == "sub" && e.is_dir));
    }

    #[test]
    fn remove_file() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.write_file("/t.txt", b"x").expect("write");
        vol.remove("/t.txt").expect("remove");
        assert_eq!(vol.read_file("/t.txt"), Err(FatError::NotFound));
    }

    #[test]
    fn remove_empty_dir() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.create_dir("/empty").expect("mkdir");
        vol.remove("/empty").expect("remove");
        assert_eq!(vol.stat("/empty"), Err(FatError::NotFound));
    }

    #[test]
    fn rename_file() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.write_file("/a.txt", b"hello").expect("write");
        vol.rename("/a.txt", "/b.txt").expect("rename");
        let data = vol.read_file("/b.txt").expect("read");
        assert_eq!(&data, b"hello");
        assert_eq!(vol.read_file("/a.txt"), Err(FatError::NotFound));
    }

    #[test]
    fn rename_dir() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.create_dir("/old").expect("mkdir");
        vol.write_file("/old/file.txt", b"data").expect("write");
        vol.rename("/old", "/new").expect("rename");
        let data = vol.read_file("/new/file.txt").expect("read");
        assert_eq!(&data, b"data");
        assert_eq!(vol.stat("/old"), Err(FatError::NotFound));
    }

    #[test]
    fn overwrite_file_replaces_content() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.write_file("/f.txt", b"old").expect("write1");
        vol.write_file("/f.txt", b"new content").expect("write2");
        let data = vol.read_file("/f.txt").expect("read");
        assert_eq!(&data, b"new content");
    }

    #[test]
    fn free_clusters_decreases_on_write() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        let before = vol.free_clusters().expect("free");
        vol.write_file("/big.bin", &vec![0xAA; 100_000])
            .expect("write");
        let after = vol.free_clusters().expect("free2");
        assert!(after < before);
    }

    /// First cluster stored in the ".." slot (entry 1) of directory `cluster`.
    fn dotdot_of(vol: &FatVolume, cluster: u32) -> u32 {
        let mut buf = vec![0u8; vol.geo.cluster_bytes()];
        read_dir_cluster(
            vol.dev,
            &vol.geo,
            vol.start_lba,
            &vol.fat,
            &vol.pending,
            cluster,
            &mut buf,
        )
        .expect("read dir cluster");
        parse_entry(&buf[DIR_ENTRY_SIZE..2 * DIR_ENTRY_SIZE])
            .expect("parse ..")
            .cluster()
    }

    #[test]
    fn dotdot_of_root_child_is_zero_and_nested_points_to_parent() {
        let dev = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&dev, 0).expect("mount");
        vol.create_dir("/top").expect("mkdir /top");
        vol.create_dir("/top/sub").expect("mkdir /top/sub");
        vol.create_dir("/other").expect("mkdir /other");
        let top = vol.dir_cluster_of("/top").expect("cluster of /top");
        let sub = vol.dir_cluster_of("/top/sub").expect("cluster of /top/sub");
        assert_eq!(dotdot_of(&vol, top), 0);
        assert_eq!(dotdot_of(&vol, sub), top);
        vol.rename("/top/sub", "/moved")
            .expect("move sub to the root");
        assert_eq!(dotdot_of(&vol, sub), 0);
        vol.rename("/moved", "/other/moved")
            .expect("move under /other");
        let other = vol.dir_cluster_of("/other").expect("cluster of /other");
        assert_eq!(dotdot_of(&vol, sub), other);
    }
}
