//! FAT table access: read the table, walk chains, allocate and free clusters.
//!
//! Every sector-level read goes through `FatCache` (a small read-through cache
//! of FAT sectors) so the large volume-wide scans (`count_free`,
//! `find_free`) touch each sector once. Writes never hit the device: they patch
//! the cached sector and stage the whole sector in the volume's `pending` map,
//! which `FatVolume::flush` mirrors into every FAT copy and FSInfo.

use super::bpb::FatGeometry;
use super::FatError;
use crate::fs::block_dev::BlockDevice;
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

/// FAT entry for a free cluster.
pub(super) const FAT_FREE: u32 = 0x0000_0000;
/// End-of-chain markers start here (FAT32 uses 0x0FFFFFF8..=0x0FFFFFFF).
pub(super) const FAT_EOC_MIN: u32 = 0x0FFF_FFF8;
/// Bad cluster marker.
pub(super) const FAT_BAD: u32 = 0x0FFF_FFF7;
/// Valid cluster bits (the top 4 bits of an entry are reserved).
pub(super) const FAT_MASK: u32 = 0x0FFF_FFFF;
/// First cluster number that may hold data.
pub(super) const FIRST_DATA_CLUSTER: u32 = 2;
/// Bytes occupied by one FAT entry.
const FAT_ENTRY_BYTES: usize = 4;
/// Maximum number of cached FAT sectors.
const FAT_CACHE_SECTORS: usize = 32;

/// True when a FAT entry denotes the end of a chain.
pub(super) fn is_eoc(value: u32) -> bool {
    value >= FAT_EOC_MIN
}

/// Read-through cache of FAT sectors, keyed by volume-relative sector index.
pub(super) struct FatCache {
    sectors: Vec<(u64, Vec<u8>)>,
}

impl FatCache {
    /// An empty cache valid for a volume with `sector_bytes`-byte sectors.
    pub(super) fn new(sector_bytes: usize) -> Self {
        debug_assert!(sector_bytes.is_multiple_of(FAT_ENTRY_BYTES));
        Self {
            sectors: Vec::new(),
        }
    }

    /// Cached copy of a sector, if present.
    fn get(&self, lba: u64) -> Option<&[u8]> {
        self.sectors
            .iter()
            .find(|(slot, _)| *slot == lba)
            .map(|(_, data)| data.as_slice())
    }

    /// Remember a clean copy of a sector.
    fn insert(&mut self, lba: u64, data: Vec<u8>) {
        if let Some(slot) = self.sectors.iter_mut().find(|(s, _)| *s == lba) {
            slot.1 = data;
            return;
        }
        if self.sectors.len() >= FAT_CACHE_SECTORS {
            self.sectors.remove(0);
        }
        self.sectors.push((lba, data));
    }

    /// Drop every cached sector (used after `flush`).
    pub(super) fn clear(&mut self) {
        self.sectors.clear();
    }
}

/// Read one FAT sector: cache first, then the volume's pending writes, then the
/// device. The sector is cached clean on the way out.
fn fat_sector(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &BTreeMap<u64, Vec<u8>>,
    lba: u64,
) -> Result<Vec<u8>, FatError> {
    if let Some(data) = cache.get(lba) {
        return Ok(data.to_vec());
    }
    if let Some(data) = pending.get(&lba) {
        let copy = data.clone();
        cache.insert(lba, copy.clone());
        return Ok(copy);
    }
    let dev_lba = start_lba + lba * geo.dev_blocks_per_sector() as u64;
    let mut buf = vec![0u8; geo.sector_bytes()];
    dev.read_blocks(dev_lba, &mut buf, geo.dev_blocks_per_sector())
        .map_err(|_| FatError::Io)?;
    cache.insert(lba, buf.clone());
    Ok(buf)
}

/// Read the FAT entry of `cluster`.
pub(super) fn fat_get(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &BTreeMap<u64, Vec<u8>>,
    cluster: u32,
) -> Result<u32, FatError> {
    if cluster < FIRST_DATA_CLUSTER || cluster > geo.last_cluster() {
        return Err(FatError::Corrupt("cluster out of range"));
    }
    let (lba, offset) = geo.fat_slot(cluster);
    let sector = fat_sector(dev, geo, start_lba, cache, pending, lba)?;
    read_entry(&sector, offset).ok_or(FatError::Corrupt("FAT entry truncated"))
}

/// Set the FAT entry of `cluster`, staging the whole sector for `flush`.
pub(super) fn fat_set(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    cluster: u32,
    value: u32,
) -> Result<(), FatError> {
    if cluster < FIRST_DATA_CLUSTER || cluster > geo.last_cluster() {
        return Err(FatError::Corrupt("cluster out of range"));
    }
    let (lba, offset) = geo.fat_slot(cluster);
    let mut sector = fat_sector(dev, geo, start_lba, cache, pending, lba)?;
    let end = offset + FAT_ENTRY_BYTES;
    sector
        .get_mut(offset..end)
        .ok_or(FatError::Corrupt("FAT entry truncated"))?
        .copy_from_slice(&(value & FAT_MASK).to_le_bytes());
    cache.insert(lba, sector.clone());
    pending.insert(lba, sector);
    Ok(())
}

/// Decode one 4-byte little-endian FAT entry from a sector buffer.
fn read_entry(sector: &[u8], offset: usize) -> Option<u32> {
    let bytes = sector.get(offset..offset + FAT_ENTRY_BYTES)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) & FAT_MASK)
}

/// Walk a cluster chain, rejecting loops, repeats and out-of-range clusters.
pub(super) fn walk_chain(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &BTreeMap<u64, Vec<u8>>,
    start: u32,
) -> Result<Vec<u32>, FatError> {
    // Cluster 0 means "no chain" (empty file / no data).
    if start == 0 {
        return Ok(Vec::new());
    }
    let mut clusters = Vec::new();
    let mut current = start;
    while !is_eoc(current) {
        if !valid_cluster(geo, current) {
            return Err(FatError::Corrupt("cluster out of range in chain"));
        }
        if clusters.contains(&current) || clusters.len() > geo.cluster_count() as usize {
            return Err(FatError::Corrupt("cluster chain loop"));
        }
        clusters.push(current);
        current = fat_get(dev, geo, start_lba, cache, pending, current)?;
    }
    Ok(clusters)
}

/// True when `cluster` may legally hold data on this volume.
fn valid_cluster(geo: &FatGeometry, cluster: u32) -> bool {
    (FIRST_DATA_CLUSTER..=geo.last_cluster()).contains(&cluster)
}

/// Find the lowest-numbered free cluster at or after `hint`, wrapping once.
pub(super) fn find_free(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &BTreeMap<u64, Vec<u8>>,
    hint: u32,
) -> Result<Option<u32>, FatError> {
    let last = geo.last_cluster();
    let start = hint.clamp(FIRST_DATA_CLUSTER, last);
    for cluster in start..=last {
        if is_free(dev, geo, start_lba, cache, pending, cluster)? {
            return Ok(Some(cluster));
        }
    }
    for cluster in FIRST_DATA_CLUSTER..start {
        if is_free(dev, geo, start_lba, cache, pending, cluster)? {
            return Ok(Some(cluster));
        }
    }
    Ok(None)
}

/// True when the FAT entry of `cluster` marks it free.
fn is_free(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &BTreeMap<u64, Vec<u8>>,
    cluster: u32,
) -> Result<bool, FatError> {
    Ok(fat_get(dev, geo, start_lba, cache, pending, cluster)? == FAT_FREE)
}

/// Allocate one free cluster marked end-of-chain, advancing `hint`.
pub(super) fn alloc_cluster(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    hint: &mut u32,
) -> Result<u32, FatError> {
    let free = find_free(dev, geo, start_lba, cache, pending, *hint)?.ok_or(FatError::NoSpace)?;
    fat_set(dev, geo, start_lba, cache, pending, free, FAT_EOC_MIN)?;
    *hint = free.saturating_add(1);
    Ok(free)
}

/// Mark every cluster of a chain free (cluster 0 means "no chain").
pub(super) fn free_chain(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &mut BTreeMap<u64, Vec<u8>>,
    start: u32,
) -> Result<(), FatError> {
    if start == 0 {
        return Ok(());
    }
    let chain = walk_chain(dev, geo, start_lba, cache, pending, start)?;
    for cluster in chain {
        fat_set(dev, geo, start_lba, cache, pending, cluster, FAT_FREE)?;
    }
    Ok(())
}

/// Count the free clusters in the FAT (used by `free_clusters` and FSInfo).
pub(super) fn count_free(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &BTreeMap<u64, Vec<u8>>,
) -> Result<u32, FatError> {
    let mut count = 0u32;
    for cluster in FIRST_DATA_CLUSTER..=geo.last_cluster() {
        if is_free(dev, geo, start_lba, cache, pending, cluster)? {
            count += 1;
        }
    }
    Ok(count)
}

/// Lowest free cluster number, or 0xFFFFFFFF when the volume is full (the
/// sentinel FSInfo stores for "no free cluster").
pub(super) fn first_free(
    dev: &dyn BlockDevice,
    geo: &FatGeometry,
    start_lba: u64,
    cache: &mut FatCache,
    pending: &BTreeMap<u64, Vec<u8>>,
) -> Result<u32, FatError> {
    Ok(find_free(dev, geo, start_lba, cache, pending, FIRST_DATA_CLUSTER)?.unwrap_or(0xFFFF_FFFF))
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::fs::block_dev::BlockError;
    use crate::fs::fatfs::bpb::parse;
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

    /// A formatted image plus its parsed geometry.
    fn fixture() -> (Vec<u8>, FatGeometry) {
        let image = formatted_image();
        let geo = parse(&image[..512], image.len() as u64 / 512).expect("geometry");
        (image, geo)
    }

    #[test]
    fn fat_get_set_round_trip() {
        let (image, geo) = fixture();
        let dev = MockDev(RefCell::new(image));
        let mut cache = FatCache::new(geo.sector_bytes());
        let mut pending = BTreeMap::new();

        assert_eq!(
            fat_get(&dev, &geo, 0, &mut cache, &pending, 2).expect("root"),
            FAT_EOC_MIN
        );
        fat_set(&dev, &geo, 0, &mut cache, &mut pending, 3, FAT_EOC_MIN).expect("set");
        assert_eq!(
            fat_get(&dev, &geo, 0, &mut cache, &pending, 3).expect("read"),
            FAT_EOC_MIN
        );
        fat_set(&dev, &geo, 0, &mut cache, &mut pending, 3, 4).expect("set2");
        assert_eq!(
            fat_get(&dev, &geo, 0, &mut cache, &pending, 3).expect("read2"),
            4
        );
    }

    #[test]
    fn fat_get_rejects_bad_cluster() {
        let (image, geo) = fixture();
        let dev = MockDev(RefCell::new(image));
        let mut cache = FatCache::new(geo.sector_bytes());
        let pending = BTreeMap::new();
        assert!(fat_get(&dev, &geo, 0, &mut cache, &pending, 1).is_err());
        assert!(fat_get(&dev, &geo, 0, &mut cache, &pending, geo.last_cluster() + 1).is_err());
    }

    #[test]
    fn walk_chain_works() {
        let (image, geo) = fixture();
        let dev = MockDev(RefCell::new(image));
        let mut cache = FatCache::new(geo.sector_bytes());
        let pending = BTreeMap::new();
        assert_eq!(
            walk_chain(&dev, &geo, 0, &mut cache, &pending, 2).expect("root chain"),
            vec![2]
        );
    }

    #[test]
    fn walk_chain_rejects_loop() {
        let (image, geo) = fixture();
        let dev = MockDev(RefCell::new(image));
        let mut cache = FatCache::new(geo.sector_bytes());
        let mut pending = BTreeMap::new();
        fat_set(&dev, &geo, 0, &mut cache, &mut pending, 3, 4).expect("link");
        fat_set(&dev, &geo, 0, &mut cache, &mut pending, 4, 3).expect("loop");
        assert_eq!(
            walk_chain(&dev, &geo, 0, &mut cache, &pending, 3),
            Err(FatError::Corrupt("cluster chain loop"))
        );
    }

    #[test]
    fn walk_chain_rejects_out_of_range() {
        let (image, geo) = fixture();
        let dev = MockDev(RefCell::new(image));
        let mut cache = FatCache::new(geo.sector_bytes());
        let mut pending = BTreeMap::new();
        fat_set(
            &dev,
            &geo,
            0,
            &mut cache,
            &mut pending,
            3,
            0x0FFF_FFF0 & FAT_MASK,
        )
        .expect("bad link");
        assert!(walk_chain(&dev, &geo, 0, &mut cache, &pending, 3).is_err());
    }

    #[test]
    fn find_free_finds_first() {
        let (image, geo) = fixture();
        let dev = MockDev(RefCell::new(image));
        let mut cache = FatCache::new(geo.sector_bytes());
        let pending = BTreeMap::new();
        assert_eq!(
            find_free(&dev, &geo, 0, &mut cache, &pending, 2).expect("find"),
            Some(3)
        );
    }

    #[test]
    fn alloc_cluster_marks_eoc() {
        let (image, geo) = fixture();
        let dev = MockDev(RefCell::new(image));
        let mut cache = FatCache::new(geo.sector_bytes());
        let mut pending = BTreeMap::new();
        let mut hint = 2;

        let clus =
            alloc_cluster(&dev, &geo, 0, &mut cache, &mut pending, &mut hint).expect("alloc");
        assert!(clus >= 3);
        assert!(is_eoc(
            fat_get(&dev, &geo, 0, &mut cache, &pending, clus).expect("read")
        ));
        assert_eq!(hint, clus + 1);
    }

    #[test]
    fn free_chain_zeros_fat() {
        let (image, geo) = fixture();
        let dev = MockDev(RefCell::new(image));
        let mut cache = FatCache::new(geo.sector_bytes());
        let mut pending = BTreeMap::new();
        let mut hint = 2;

        let clus = alloc_cluster(&dev, &geo, 0, &mut cache, &mut pending, &mut hint).expect("a");
        let clus2 = alloc_cluster(&dev, &geo, 0, &mut cache, &mut pending, &mut hint).expect("b");
        fat_set(&dev, &geo, 0, &mut cache, &mut pending, clus, clus2).expect("link");

        free_chain(&dev, &geo, 0, &mut cache, &mut pending, clus).expect("free");
        assert_eq!(
            fat_get(&dev, &geo, 0, &mut cache, &pending, clus).expect("r1"),
            FAT_FREE
        );
        assert_eq!(
            fat_get(&dev, &geo, 0, &mut cache, &pending, clus2).expect("r2"),
            FAT_FREE
        );
    }

    #[test]
    fn free_chain_ignores_zero() {
        let (image, geo) = fixture();
        let dev = MockDev(RefCell::new(image));
        let mut cache = FatCache::new(geo.sector_bytes());
        let mut pending = BTreeMap::new();
        free_chain(&dev, &geo, 0, &mut cache, &mut pending, 0).expect("free of empty file");
    }

    #[test]
    fn count_free_decreases_on_alloc() {
        let (image, geo) = fixture();
        let dev = MockDev(RefCell::new(image));
        let mut cache = FatCache::new(geo.sector_bytes());
        let mut pending = BTreeMap::new();
        let mut hint = 2;

        let before = count_free(&dev, &geo, 0, &mut cache, &pending).expect("before");
        alloc_cluster(&dev, &geo, 0, &mut cache, &mut pending, &mut hint).expect("alloc");
        let after = count_free(&dev, &geo, 0, &mut cache, &pending).expect("after");
        assert_eq!(after, before - 1);
    }

    #[test]
    fn first_free_returns_first() {
        let (image, geo) = fixture();
        let dev = MockDev(RefCell::new(image));
        let mut cache = FatCache::new(geo.sector_bytes());
        let pending = BTreeMap::new();
        assert_eq!(
            first_free(&dev, &geo, 0, &mut cache, &pending).expect("first"),
            3
        );
    }
}
