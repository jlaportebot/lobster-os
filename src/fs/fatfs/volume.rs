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
        if scan_cluster(
            &mut out,
            &mut lfn_chunks,
            dev,
            geo,
            start_lba,
            pending,
            cluster,
            first_cluster,
        )? {
            break 'scan;
        }
    }
    Ok(out)
}

/// Decode one directory cluster's entries into `out`, appending LFN chunks to
/// `lfn_chunks`. Returns `true` when a `0x00` first byte ends the directory.
#[allow(clippy::too_many_arguments)]
fn scan_cluster(
    out: &mut Vec<FoundEntry>,
    lfn_chunks: &mut Vec<DirEntryView>,
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    pending: &BTreeMap<u64, Vec<u8>>,
    cluster: u32,
    dir_cluster: u32,
) -> Result<bool, FatError> {
    let buf = read_dir_cluster_owned(dev, geo, start_lba, pending, cluster)?;
    let entries_per_cluster = geo.cluster_bytes() / DIR_ENTRY_SIZE;
    for idx in 0..entries_per_cluster {
        let off = idx * DIR_ENTRY_SIZE;
        let raw = &buf[off..off + DIR_ENTRY_SIZE];
        if raw[0] == 0x00 {
            return Ok(true);
        }
        let entry = parse_entry(raw).map_err(|_| FatError::Corrupt("short dir entry"))?;
        if entry.is_deleted() {
            lfn_chunks.clear();
            continue;
        }
        if entry.is_lfn() {
            lfn_chunks.push(entry);
            continue;
        }
        push_regular_entry(out, lfn_chunks, entry, cluster, idx as u32, dir_cluster)?;
    }
    Ok(false)
}

/// Push a regular (non-LFN, non-deleted) entry into `out`, decoding any
/// accumulated LFN chunks as its long name.
fn push_regular_entry(
    out: &mut Vec<FoundEntry>,
    lfn_chunks: &mut Vec<DirEntryView>,
    entry: DirEntryView,
    cluster: u32,
    index: u32,
    dir_cluster: u32,
) -> Result<(), FatError> {
    if entry.is_volume_label() || entry.is_dot() {
        return Ok(());
    }
    if !entry.is_file() && !entry.is_dir() {
        return Ok(());
    }
    let lfn_count = lfn_chunks.len() as u32;
    let long = decode_lfn_chunk(lfn_chunks, &entry)?;
    out.push(build_found_entry(
        entry,
        long,
        cluster,
        index,
        dir_cluster,
        lfn_count,
    ));
    Ok(())
}

/// Read one directory cluster (with pending overlay) into an owned buffer.
fn read_dir_cluster_owned(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    pending: &BTreeMap<u64, Vec<u8>>,
    cluster: u32,
) -> Result<Vec<u8>, FatError> {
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
    Ok(buf)
}

/// Decode the LFN name for `entry` from previously collected LFN chunks.
fn decode_lfn_chunk(
    lfn_chunks: &mut Vec<DirEntryView>,
    entry: &DirEntryView,
) -> Result<Option<String>, FatError> {
    if lfn_chunks.is_empty() {
        return Ok(None);
    }
    let short_cksum = super::dir::lfn_checksum(&entry.name);
    let mut chunks = Vec::new();
    for lfn in lfn_chunks.iter() {
        if let Some(chunk) = super::dir::parse_lfn(&lfn.raw) {
            chunks.push(chunk);
        }
    }
    let decoded = super::dir::decode_lfn(&chunks, short_cksum);
    *lfn_chunks = Vec::new();
    Ok(decoded)
}

/// Build a `FoundEntry` from a decoded directory entry.
fn build_found_entry(
    entry: DirEntryView,
    long: Option<String>,
    cluster: u32,
    index: u32,
    dir_cluster: u32,
    lfn_count: u32,
) -> FoundEntry {
    FoundEntry {
        entry,
        long,
        loc: SlotLoc {
            cluster,
            index,
            lfn_count,
        },
        dir_cluster,
    }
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
    while cluster_pos < chain.len() {
        let cluster = chain[cluster_pos];
        read_dir_cluster(dev, geo, start_lba, cache, pending, cluster, &mut buffer)?;
        if let Some(loc) = find_free_run_in_cluster(
            &buffer,
            cluster,
            entries_per_cluster,
            &mut free_run,
            &mut run_start,
            slots,
        )? {
            return finalize_free_run(dev, geo, start_lba, cache, pending, loc, &mut buffer);
        }
        cluster_pos += 1;
        if cluster_pos == chain.len() {
            append_if_needed(dev, geo, start_lba, cache, pending, &mut buffer, &mut chain)?;
        }
    }
    Err(FatError::Corrupt(
        "directory chain exhausted without free slots",
    ))
}

/// Append a fresh cluster to `chain` when we have reached its end.
fn append_if_needed(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    buffer: &mut [u8],
    chain: &mut Vec<u32>,
) -> Result<(), FatError> {
    let last = chain[chain.len() - 1];
    append_dir_cluster(dev, geo, start_lba, cache, pending, buffer, chain, last)
}

/// Read `loc.cluster`, clear preceding zeros, write it back, and return `loc`.
fn finalize_free_run(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    loc: SlotLoc,
    buffer: &mut [u8],
) -> Result<SlotLoc, FatError> {
    // Make sure the buffer holds the start cluster so we can
    // rewrite any preceding 0x00 slots to 0xE5.
    read_dir_cluster(dev, geo, start_lba, cache, pending, loc.cluster, buffer)?;
    clear_preceding_zeros(buffer, loc.index);
    write_dir_cluster(dev, geo, start_lba, cache, pending, loc.cluster, buffer)?;
    Ok(loc)
}

/// Scan one cluster buffer for a free run of `slots` entries.
///
/// Updates `free_run` and `run_start` across cluster boundaries. Returns
/// `Some(SlotLoc)` when a complete run is found within this cluster.
fn find_free_run_in_cluster(
    buffer: &[u8],
    cluster: u32,
    entries_per_cluster: usize,
    free_run: &mut u32,
    run_start: &mut Option<(u32, u32)>,
    slots: u32,
) -> Result<Option<SlotLoc>, FatError> {
    for idx in 0..entries_per_cluster {
        let off = idx * DIR_ENTRY_SIZE;
        let first_byte = buffer[off];
        if first_byte == 0x00 || first_byte == 0xE5 {
            if *free_run == 0 {
                *run_start = Some((cluster, idx as u32));
            }
            *free_run += 1;
            if *free_run >= slots {
                let (start_cluster, start_idx) =
                    run_start.ok_or_else(|| FatError::Corrupt("free run start missing"))?;
                return Ok(Some(SlotLoc {
                    cluster: start_cluster,
                    index: start_idx,
                    lfn_count: 0, // not used for writes
                }));
            }
        } else {
            *free_run = 0;
            *run_start = None;
        }
    }
    Ok(None)
}

/// Rewrite any `0x00` slots before `start_idx` in `buffer` as `0xE5`.
fn clear_preceding_zeros(buffer: &mut [u8], start_idx: u32) {
    for j in 0..start_idx as usize {
        let jo = j * DIR_ENTRY_SIZE;
        if buffer[jo] == 0x00 {
            buffer[jo] = 0xE5;
        }
    }
}

/// Append a fresh zeroed cluster to `chain` and link it after `last`.
#[allow(clippy::too_many_arguments)]
fn append_dir_cluster(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    buffer: &mut [u8],
    chain: &mut Vec<u32>,
    last: u32,
) -> Result<(), FatError> {
    let new = alloc_cluster(dev, geo, start_lba, cache, pending, &mut 2)?;
    fat_set(dev, geo, start_lba, cache, pending, last, new)?;
    fat_set(dev, geo, start_lba, cache, pending, new, FAT_EOC_MIN)?;
    buffer.fill(0);
    write_dir_cluster(dev, geo, start_lba, cache, pending, new, buffer)?;
    chain.push(new);
    Ok(())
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

/// Resolve all path components except the last, returning the parent cluster
/// and the final component name.
fn resolve_path<'a>(vol: &mut FatVolume<'_>, path: &'a str) -> Result<(u32, &'a str), FatError> {
    let comps = components(path)?;
    if comps.is_empty() {
        return Err(FatError::InvalidName);
    }
    let name = comps[comps.len() - 1];
    if comps.len() == 1 {
        return Ok((vol.geo.root_cluster(), name));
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
    Ok((dir, name))
}

/// Resolve an existing entry at `path`.
fn resolve_existing_inner(vol: &mut FatVolume, path: &str) -> Result<FoundEntry, FatError> {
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
    find_entry(&entries, comps[comps.len() - 1])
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
#[allow(clippy::too_many_arguments)]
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
    let pos = find_cluster_position(&chain, loc.cluster)?;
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
    stage_delete_prev_cluster_if_needed(
        dev,
        geo,
        start_lba,
        cache,
        pending,
        &chain,
        pos,
        entries_per_cluster,
        lfn_count,
        loc.index,
    )?;
    Ok(())
}

/// Position of `cluster` within its directory chain.
fn find_cluster_position(chain: &[u32], cluster: u32) -> Result<usize, FatError> {
    chain
        .iter()
        .position(|&c| c == cluster)
        .ok_or(FatError::Corrupt("directory cluster not in its own chain"))
}

/// Mark remaining LFN entries at the end of the previous cluster, when needed.
#[allow(clippy::too_many_arguments)]
fn stage_delete_prev_cluster_if_needed(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    chain: &[u32],
    pos: usize,
    entries_per_cluster: usize,
    lfn_count: u32,
    loc_index: u32,
) -> Result<(), FatError> {
    if loc_index >= lfn_count {
        return Ok(());
    }
    if pos == 0 {
        return Err(FatError::Corrupt("LFN entries precede the directory start"));
    }
    let remaining = lfn_count - loc_index;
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
    )
}

/// Mark entry slots `[first ..= last]` (inclusive) of one cluster as 0xE5.
#[allow(clippy::too_many_arguments)]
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
#[allow(clippy::too_many_arguments)]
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
#[allow(clippy::too_many_arguments)]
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
///
/// Every sector of every allocated cluster is staged, including all-zero
/// sectors, so a reused cluster never exposes stale bytes from a deleted file.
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
    let mut first = 0u32;
    let mut prev = 0u32;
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
            pending.insert(sec_lba, chunk.to_vec());
        }
        remaining = &remaining[to_write..];
        prev = clus;
    }
    fat_set(dev, geo, start_lba, cache, pending, prev, FAT_EOC_MIN)?;
    Ok(first)
}

/// Build the short name + NT case bits for a new entry, plus the packed short
/// name bytes. Returns an error when the short name cannot be packed.
fn short_name_for(
    name: &str,
    taken_short: &dyn Fn(&str) -> bool,
) -> Result<([u8; DIR_ENTRY_SIZE - 21], u8), FatError> {
    // DIR_ENTRY_SIZE - 21 == 11: the packed short-name field is 11 bytes.
    let _ = taken_short;
    let (short_display, nt_reserved) = if is_case_short_name(name) {
        (name.to_uppercase(), short_case_bits(name))
    } else if is_short_name(name) {
        (String::from(name), 0)
    } else {
        (generate_short(name, taken_short), 0)
    };
    let short = pack_short(&short_display).ok_or(FatError::Corrupt("short name does not pack"))?;
    Ok((short, nt_reserved))
}

/// Staged state saved before a mutating operation so that a failure can undo it.
struct Checkpoint {
    pending: BTreeMap<u64, Vec<u8>>,
    free_hint: u32,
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
        let (dir, name) = resolve_path(self, path)?;
        let entries = scan_dir(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &self.pending,
            dir,
        )?;
        let found = find_entry(&entries, name).ok_or(FatError::NotFound)?;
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
        self.atomically(|v| v.write_file_inner(path, data))
    }

    /// Inner body of `write_file`, run inside `atomically`.
    fn write_file_inner(&mut self, path: &str, data: &[u8]) -> Result<(), FatError> {
        if data.len() > u32::MAX as usize {
            return Err(FatError::FileTooLarge);
        }
        let (parent, name, entries) = self.write_file_prepare(path)?;
        let existing_idx = Self::find_existing_file(&entries, name)?;
        // Pick a short name and write the new file data.
        let taken_short = |n: &str| entries.iter().any(|e| short_display(&e.entry.name) == n);
        let (short, nt_reserved) = self.write_file_short_name(name, &entries, &taken_short)?;
        let attr = 0x20;
        let first = write_file_data(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &mut self.pending,
            data,
            &mut self.free_hint,
        )?;
        let set = build_entry_set(
            name,
            &short,
            attr,
            nt_reserved,
            first,
            data.len() as u32,
            &self.now,
        );
        // If overwriting, free the old chain and stage its entry deletion.
        if let Some(loc) = existing_idx {
            self.replace_existing_file(&entries, loc, parent)?;
        }
        // Find a slot and stage the entry set.
        self.write_file_stage_entry(parent, &set)?;
        Ok(())
    }

    /// Validate path, resolve parent, scan directory: returns (parent, name, entries).
    fn write_file_prepare<'a>(
        &mut self,
        path: &'a str,
    ) -> Result<(u32, &'a str, Vec<FoundEntry>), FatError> {
        let comps = components(path)?;
        if comps.is_empty() {
            return Err(FatError::InvalidName);
        }
        let name = comps[comps.len() - 1];
        let parent = self.resolve_parent(path)?;
        self.validate_name_for_write(name)?;
        let entries = scan_dir(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &self.pending,
            parent,
        )?;
        Ok((parent, name, entries))
    }

    /// Validate a name for writing: reject empty and invalid names.
    fn validate_name_for_write(&mut self, name: &str) -> Result<(), FatError> {
        validate(name)?;
        Ok(())
    }

    /// Determine the short name and NT case bits for `name`, given taken shorts.
    fn write_file_short_name(
        &mut self,
        name: &str,
        entries: &[FoundEntry],
        taken_short: &dyn Fn(&str) -> bool,
    ) -> Result<([u8; 11], u8), FatError> {
        let _ = entries;
        short_name_for(name, taken_short)
    }

    /// Find a directory slot for `set` and stage it under `parent`.
    fn write_file_stage_entry(
        &mut self,
        parent: u32,
        set: &[PreparedEntry],
    ) -> Result<(), FatError> {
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
            set,
        )?;
        Ok(())
    }

    /// Free the old cluster chain and stage deletion of its entry set.
    fn replace_existing_file(
        &mut self,
        entries: &[FoundEntry],
        loc: SlotLoc,
        parent: u32,
    ) -> Result<(), FatError> {
        let old_cluster = entries
            .iter()
            .find(|e| e.loc == loc)
            .ok_or(FatError::Corrupt("existing entry not found"))?
            .entry
            .cluster();
        free_chain(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &mut self.pending,
            old_cluster,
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
        Ok(())
    }

    /// Find an existing file entry by name in `entries`, returning its location.
    fn find_existing_file(entries: &[FoundEntry], name: &str) -> Result<Option<SlotLoc>, FatError> {
        if !name_taken(entries, name) {
            return Ok(None);
        }
        let found = find_entry(entries, name).ok_or(FatError::NotFound)?;
        if found.entry.is_dir() {
            return Err(FatError::IsADirectory);
        }
        Ok(Some(found.loc))
    }

    pub fn create_dir(&mut self, path: &str) -> Result<(), FatError> {
        self.atomically(|v| v.create_dir_inner(path))
    }

    /// Inner body of `create_dir`, run inside `atomically`.
    fn create_dir_inner(&mut self, path: &str) -> Result<(), FatError> {
        let comps = components(path)?;
        if comps.is_empty() {
            return Err(FatError::InvalidName);
        }
        let name = comps[comps.len() - 1];
        self.validate_name_for_write(name)?;
        let parent = self.resolve_parent(path)?;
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
        // Allocate a cluster, initialize "." and "..", and pick a short name.
        let (clus, short, nt_reserved) = self.create_dir_allocate_init(parent, &entries, name)?;
        let set = build_entry_set(name, &short, 0x10, nt_reserved, clus, 0, &self.now);
        // Find a slot and stage the entry set.
        self.create_dir_stage_entry(parent, &set)?;
        Ok(())
    }

    /// Allocate a directory cluster, init its "."/".." entries, and pick a short name.
    fn create_dir_allocate_init(
        &mut self,
        parent: u32,
        entries: &[FoundEntry],
        name: &str,
    ) -> Result<(u32, [u8; 11], u8), FatError> {
        let clus = alloc_cluster(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &mut self.pending,
            &mut self.free_hint,
        )?;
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
        let taken_short = |n: &str| entries.iter().any(|e| short_display(&e.entry.name) == n);
        let (short, nt_reserved) = short_name_for(name, &taken_short)?;
        Ok((clus, short, nt_reserved))
    }

    /// Find a directory slot for `set` and stage it under `parent`.
    fn create_dir_stage_entry(
        &mut self,
        parent: u32,
        set: &[PreparedEntry],
    ) -> Result<(), FatError> {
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
            set,
        )?;
        Ok(())
    }

    pub fn remove(&mut self, path: &str) -> Result<(), FatError> {
        self.atomically(|v| v.remove_inner(path))
    }

    /// Inner body of `remove`, run inside `atomically`.
    fn remove_inner(&mut self, path: &str) -> Result<(), FatError> {
        let entry = resolve_existing_inner(self, path)?;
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
        self.atomically(|v| v.rename_inner(from, to))
    }

    /// Inner body of `rename`, run inside `atomically`.
    fn rename_inner(&mut self, from: &str, to: &str) -> Result<(), FatError> {
        let src = resolve_existing_inner(self, from)?;
        // Resolve and validate the target.
        let (to_parent, to_name, to_entries) = self.rename_resolve_target(to)?;
        if name_taken(&to_entries, to_name) {
            return Err(FatError::AlreadyExists);
        }
        let src_is_dir = src.entry.is_dir();
        let src_cluster = src.entry.cluster();
        let src_size = src.entry.file_size;
        // Refuse to move a directory into its own subtree.
        if src_is_dir && self.is_descendant_of(to_parent, src_cluster)? {
            return Err(FatError::InvalidName);
        }
        // Build new entry set with new name.
        let taken_short = |n: &str| to_entries.iter().any(|e| short_display(&e.entry.name) == n);
        let (short, nt_reserved) = short_name_for(to_name, &taken_short)?;
        let attr = if src_is_dir { 0x10 } else { 0x20 };
        let now = self.now;
        let set = build_entry_set(
            to_name,
            &short,
            attr,
            nt_reserved,
            src_cluster,
            src_size,
            &now,
        );
        // Delete from source, insert into destination, update ".." if moved.
        self.rename_stage_entry_sets(&src, to_parent, &set)?;
        Ok(())
    }

    /// Resolve and validate the rename target path.
    fn rename_resolve_target<'a>(
        &mut self,
        to: &'a str,
    ) -> Result<(u32, &'a str, Vec<FoundEntry>), FatError> {
        let to_comps = components(to)?;
        if to_comps.is_empty() {
            return Err(FatError::InvalidName);
        }
        let to_name = to_comps[to_comps.len() - 1];
        validate(to_name)?;
        let to_parent = self.resolve_parent(to)?;
        let to_entries = scan_dir(
            self.dev,
            &self.geo,
            self.start_lba,
            &mut self.fat,
            &self.pending,
            to_parent,
        )?;
        Ok((to_parent, to_name, to_entries))
    }

    /// Stage delete of the source entry, insert at destination, update ".." if needed.
    fn rename_stage_entry_sets(
        &mut self,
        src: &FoundEntry,
        to_parent: u32,
        set: &[PreparedEntry],
    ) -> Result<(), FatError> {
        // Delete from source.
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
        // Insert into destination.
        let _loc = self.rename_stage_insert(to_parent, set)?;
        // If it's a directory and moved to a different parent, update its "..".
        if src.entry.is_dir() && src.loc.cluster != to_parent {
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
        Ok(())
    }

    /// Find a slot under `to_parent` and stage `set` there. Returns the slot loc.
    fn rename_stage_insert(
        &mut self,
        to_parent: u32,
        set: &[PreparedEntry],
    ) -> Result<SlotLoc, FatError> {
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
            set,
        )?;
        Ok(loc)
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
        write_fsinfo_fields(&mut fsinfo, free, next);
        self.pending
            .insert(self.geo.fs_info_sector() as u64, fsinfo.to_vec());
        // Write all pending sectors to the device (both FAT copies)
        let staged = core::mem::take(&mut self.pending);
        for (lba, data) in staged {
            write_staged_sector(self, lba, &data)?;
        }
        self.fat.clear();
        Ok(())
    }

    /// Run `op`; on error restore the staged writes and drop the FAT cache, so
    /// the volume is exactly as before the operation.
    fn atomically<T>(
        &mut self,
        op: impl FnOnce(&mut Self) -> Result<T, FatError>,
    ) -> Result<T, FatError> {
        let saved = Checkpoint {
            pending: self.pending.clone(),
            free_hint: self.free_hint,
        };
        let result = op(self);
        if result.is_err() {
            self.pending = saved.pending;
            self.free_hint = saved.free_hint;
            self.fat.clear();
        }
        result
    }

    fn resolve_existing(&mut self, path: &str) -> Result<FoundEntry, FatError> {
        resolve_existing_inner(self, path)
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

    /// Resolve the parent directory cluster of `path` (all but the last
    /// component). Used by the mutating operations.
    fn resolve_parent(&mut self, path: &str) -> Result<u32, FatError> {
        let comps = components(path)?;
        if comps.is_empty() {
            return Err(FatError::InvalidName);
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
        Ok(dir)
    }
}

/// Write the free-cluster count and next-free hint into an FSInfo sector buffer.
fn write_fsinfo_fields(fsinfo: &mut [u8; 512], free: u32, next: u32) {
    fsinfo[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    fsinfo[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    fsinfo[488..492].copy_from_slice(&free.to_le_bytes());
    fsinfo[492..496].copy_from_slice(&next.to_le_bytes());
    fsinfo[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());
}

/// Write one staged sector to the device, mirroring FAT sectors to all copies.
fn write_staged_sector(vol: &FatVolume, lba: u64, data: &[u8]) -> Result<(), FatError> {
    if lba >= vol.geo.fat_start() && lba < vol.geo.fat_start() + vol.geo.fat_sectors() as u64 {
        // Write to all FAT copies
        for copy in 0..vol.geo.fat_copies() {
            let copy_lba = lba + copy as u64 * vol.geo.fat_sectors() as u64;
            let dev_lba = vol.start_lba + copy_lba * vol.geo.dev_blocks_per_sector() as u64;
            vol.dev
                .write_blocks(dev_lba, data, vol.geo.dev_blocks_per_sector())
                .map_err(|_| FatError::Io)?;
        }
    } else {
        let dev_lba = vol.start_lba + lba * vol.geo.dev_blocks_per_sector() as u64;
        vol.dev
            .write_blocks(dev_lba, data, vol.geo.dev_blocks_per_sector())
            .map_err(|_| FatError::Io)?;
    }
    Ok(())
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
        let vol = FatVolume::mount(&disk, 0).expect("mount");
        assert_eq!(vol.label(), "LOBSTER");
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

    // ---- Bug 1: atomicity tests ----

    #[test]
    fn failed_write_leaves_volume_unchanged() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        // Fill the volume until NoSpace.
        let chunk = [0xAAu8; 1 << 20];
        let mut written = 0;
        loop {
            match vol.write_file(&format!("/fill{written:03}.bin"), &chunk) {
                Ok(()) => written += 1,
                Err(FatError::NoSpace) => break,
                Err(e) => panic!("unexpected error: {:?}", e),
            }
            assert!(written < 70_000, "volume accepted too many files");
        }
        let before = vol.free_clusters().expect("free");
        // Attempt one more write - this should fail and leave the volume unchanged.
        let err = vol.write_file(&format!("/fill{written:03}.bin"), &chunk);
        assert_eq!(err, Err(FatError::NoSpace));
        let after = vol.free_clusters().expect("free");
        assert_eq!(after, before, "free clusters changed after failed write");
        // The failed file name must not exist.
        assert_eq!(
            vol.stat(&format!("/fill{written:03}.bin")),
            Err(FatError::NotFound)
        );
        // Removing a file frees exactly its clusters (one cluster per 512 bytes).
        vol.remove(&format!("/fill{:03}.bin", written - 1))
            .expect("remove last written");
        let freed = vol.free_clusters().expect("free after remove");
        assert_eq!(
            freed,
            before + 2048,
            "removing one 1 MiB file should free 2048 clusters"
        );
    }

    #[test]
    fn failed_mkdir_leaves_volume_unchanged() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        // Fill the volume until NoSpace.
        let chunk = [0xAAu8; 1 << 20];
        let mut written = 0;
        loop {
            match vol.write_file(&format!("/fill{written:03}.bin"), &chunk) {
                Ok(()) => written += 1,
                Err(FatError::NoSpace) => break,
                Err(e) => panic!("unexpected error: {:?}", e),
            }
            assert!(written < 70_000, "volume accepted too many files");
        }
        let before = vol.free_clusters().expect("free");
        let before_entries = vol.read_dir("/").expect("read_dir");
        // create_dir should not leak clusters even when it fails.
        let err = vol.create_dir("/newdir");
        match err {
            Err(FatError::NoSpace) => {}
            Ok(()) => {
                vol.remove("/newdir").expect("remove newdir");
            }
            Err(e) => panic!("unexpected error: {:?}", e),
        }
        // Free clusters unchanged.
        assert_eq!(vol.free_clusters().expect("free"), before);
        // read_dir of the parent is unchanged.
        let after_entries = vol.read_dir("/").expect("read_dir");
        assert_eq!(before_entries.len(), after_entries.len());
    }

    // ---- Bug 2: zero-sector test ----

    #[test]
    fn rewrite_reused_clusters_reads_back_zeros() {
        let disk = MockDev(RefCell::new(formatted_image()));
        // Write a file of non-zero bytes.
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("mount");
            let data = [0x42u8; 4096];
            vol.write_file("/data.bin", &data).expect("write");
            vol.flush().expect("flush");
        }
        // Remove it, then write a same-size file of zeros.
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("mount");
            vol.remove("/data.bin").expect("remove");
            let zeros = [0u8; 4096];
            vol.write_file("/data.bin", &zeros).expect("write zeros");
            vol.flush().expect("flush");
        }
        // Remount and read back: all zeros.
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("mount");
            let back = vol.read_file("/data.bin").expect("read");
            assert_eq!(back, vec![0u8; 4096]);
        }
    }

    /// Generate deterministic pseudo-random data for round-trip tests.
    fn gen(seed: u64, size: usize) -> Vec<u8> {
        (0..size)
            .map(|i| ((seed * 31 + i as u64 * 7 + (i as u64 >> 8)) & 0xFF) as u8)
            .collect()
    }

    #[test]
    fn large_file_in_renamed_dir_survives_remount() {
        let disk = MockDev(RefCell::new(formatted_image()));
        let data = gen(27, 2_000_000);
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("mount");
            vol.create_dir("/newdir").expect("mkdir /newdir");
            vol.create_dir("/newdir/sub").expect("mkdir /newdir/sub");
            vol.create_dir("/docs").expect("mkdir /docs");
            vol.create_dir("/docs/deep").expect("mkdir /docs/deep");
            vol.create_dir("/docs/deep/er")
                .expect("mkdir /docs/deep/er");
            vol.create_dir("/docs/deep/er/path")
                .expect("mkdir /docs/deep/er/path");
            vol.rename("/docs/deep", "/newdir/deep")
                .expect("rename deep");
            vol.write_file("/newdir/deep/er/path/bottom file.dat", &data)
                .expect("write bottom file.dat");
            vol.flush().expect("flush");
        }
        // Remount and verify the large file reads back correctly.
        let mut vol = FatVolume::mount(&disk, 0).expect("remount");
        let back = vol
            .read_file("/newdir/deep/er/path/bottom file.dat")
            .expect("read back");
        assert_eq!(back, data);
    }
}
