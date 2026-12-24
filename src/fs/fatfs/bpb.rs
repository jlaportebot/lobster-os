//! FAT32 BIOS Parameter Block (BPB) parsing and validation.
//!
//! Everything is read from the boot sector through bounds-checked helper
//! functions, so a corrupt or foreign sector yields `NotFat32` instead of a
//! panic.

use super::disk::BLOCK;
use super::FatError;

/// Offset of the bytes-per-sector field.
const OFF_BYTES_PER_SECTOR: usize = 11;
/// Offset of the sectors-per-cluster field.
const OFF_SECTORS_PER_CLUSTER: usize = 13;
/// Offset of the reserved-sector count.
const OFF_RESERVED_SECTORS: usize = 14;
/// Offset of the FAT count.
const OFF_NUM_FATS: usize = 16;
/// Offset of the 16-bit root entry count (must be 0 on FAT32).
const OFF_ROOT_ENTRIES: usize = 17;
/// Offset of the 16-bit total sector count (must be 0 on FAT32).
const OFF_TOTAL_16: usize = 19;
/// Offset of the 16-bit FAT size (must be 0 on FAT32).
const OFF_FAT_SIZE_16: usize = 22;
/// Offset of the 32-bit total sector count.
const OFF_TOTAL_32: usize = 32;
/// Offset of the 32-bit sectors-per-FAT.
const OFF_FAT_SIZE_32: usize = 36;
/// Offset of the root-directory cluster.
const OFF_ROOT_CLUSTER: usize = 44;
/// Offset of the FSInfo sector index.
const OFF_FS_INFO: usize = 48;
/// Offset of the 11-byte volume label.
const OFF_VOLUME_LABEL: usize = 71;
/// Offset of the 0x55AA boot-sector signature.
const OFF_SIGNATURE: usize = 510;
/// Smallest and largest supported bytes-per-sector values.
const MIN_SECTOR_BYTES: u32 = 512;
const MAX_SECTOR_BYTES: u32 = 4096;
/// Offset of the extended flags (FAT mirroring and active FAT).
const OFF_EXT_FLAGS: usize = 40;
/// Extended flag: only the active FAT is maintained.
const MIRROR_OFF: u16 = 0x80;
/// Extended flag bits naming the active FAT.
const ACTIVE_FAT: u16 = 0x0F;
/// FSInfo sector number meaning "none".
const NO_FS_INFO: u16 = 0xFFFF;
/// Bytes in one FAT32 entry.
const FAT_ENTRY_BYTES: u64 = 4;
/// Largest cluster count whose cluster numbers stay below the bad marker.
const FAT32_MAX_CLUSTERS: u32 = 0x0FFF_FFF5;
/// Minimum cluster count that distinguishes FAT32 from FAT12/FAT16.
const FAT32_MIN_CLUSTERS: u32 = 65525;
/// Value of the boot-sector signature, read as a little-endian u16 from the
/// on-disk bytes `55 AA` at offset 510-511.
const BOOT_SIGNATURE: u16 = 0xAA55;
/// Cluster numbers 0 and 1 are reserved; data clusters start at 2.
const FIRST_CLUSTER: u32 = 2;

/// Geometry of a validated FAT32 volume. "Block" means a 512-byte device
/// block counted from the start of the volume.
#[derive(Debug, PartialEq)]
pub(super) struct FatGeometry {
    bytes_per_sector: u32,
    sectors_per_cluster: u32,
    reserved_sectors: u32,
    num_fats: u32,
    fat_sectors: u32,
    root_cluster: u32,
    cluster_count: u32,
    fs_info_sector: u16,
    ext_flags: u16,
    volume_label: [u8; 11],
}

impl FatGeometry {
    fn blocks_per_sector(&self) -> u64 {
        u64::from(self.bytes_per_sector) / BLOCK as u64
    }

    /// Device blocks in one cluster.
    pub(super) fn cluster_blocks(&self) -> u64 {
        u64::from(self.sectors_per_cluster) * self.blocks_per_sector()
    }

    /// Bytes in one cluster.
    pub(super) fn cluster_bytes(&self) -> usize {
        (self.sectors_per_cluster * self.bytes_per_sector) as usize
    }

    /// First cluster of the root directory.
    pub(super) fn root_cluster(&self) -> u32 {
        self.root_cluster
    }

    /// Number of data clusters (clusters 2 ..= cluster_count + 1).
    pub(super) fn cluster_count(&self) -> u32 {
        self.cluster_count
    }

    /// Highest valid cluster number.
    pub(super) fn last_cluster(&self) -> u32 {
        self.cluster_count + FIRST_CLUSTER - 1
    }

    /// True when `cluster` names a data cluster of this volume.
    pub(super) fn is_cluster(&self, cluster: u32) -> bool {
        (FIRST_CLUSTER..=self.last_cluster()).contains(&cluster)
    }

    /// True when only the active FAT is kept up to date (BPB_ExtFlags bit 7).
    fn single_fat(&self) -> bool {
        self.ext_flags & MIRROR_OFF != 0
    }

    /// First block of the FAT that is read.
    pub(super) fn fat_start(&self) -> u64 {
        let active = if self.single_fat() {
            u64::from(self.ext_flags & ACTIVE_FAT)
        } else {
            0
        };
        (u64::from(self.reserved_sectors) + active * u64::from(self.fat_sectors))
            * self.blocks_per_sector()
    }

    /// Blocks in one FAT copy.
    pub(super) fn fat_blocks(&self) -> u64 {
        u64::from(self.fat_sectors) * self.blocks_per_sector()
    }

    /// Number of FAT copies that writes must reach.
    pub(super) fn fat_copies(&self) -> u64 {
        if self.single_fat() {
            1
        } else {
            u64::from(self.num_fats)
        }
    }

    /// First block of the data region.
    pub(super) fn data_start(&self) -> u64 {
        (u64::from(self.reserved_sectors) + u64::from(self.num_fats) * u64::from(self.fat_sectors))
            * self.blocks_per_sector()
    }

    /// First block of cluster `cluster`, which the caller has range checked.
    pub(super) fn cluster_block(&self, cluster: u32) -> u64 {
        self.data_start() + u64::from(cluster - FIRST_CLUSTER) * self.cluster_blocks()
    }

    /// FAT block and byte offset holding the FAT slot of `cluster`.
    pub(super) fn fat_slot(&self, cluster: u32) -> (u64, usize) {
        let byte = u64::from(cluster) * FAT_ENTRY_BYTES;
        (
            self.fat_start() + byte / BLOCK as u64,
            (byte % BLOCK as u64) as usize,
        )
    }

    /// Block of the FSInfo sector, unless the BPB says there is none or points
    /// outside the reserved area.
    pub(super) fn fs_info_block(&self) -> Option<u64> {
        let sector = self.fs_info_sector;
        let usable =
            sector != 0 && sector != NO_FS_INFO && u32::from(sector) < self.reserved_sectors;
        usable.then(|| u64::from(sector) * self.blocks_per_sector())
    }

    /// BPB volume label.
    pub(super) fn volume_label(&self) -> &[u8; 11] {
        &self.volume_label
    }
}

/// Parse and validate the boot sector `boot` of a volume that can occupy
/// `dev_blocks` 512-byte device blocks.
pub(super) fn parse(boot: &[u8], dev_blocks: u64) -> Result<FatGeometry, FatError> {
    check_signature(boot)?;
    let mut geo = FatGeometry {
        bytes_per_sector: u32::from(u16_at(boot, OFF_BYTES_PER_SECTOR)?),
        sectors_per_cluster: u32::from(byte_at(boot, OFF_SECTORS_PER_CLUSTER)),
        reserved_sectors: u32::from(u16_at(boot, OFF_RESERVED_SECTORS)?),
        num_fats: u32::from(byte_at(boot, OFF_NUM_FATS)),
        fat_sectors: u32_at(boot, OFF_FAT_SIZE_32)?,
        root_cluster: u32_at(boot, OFF_ROOT_CLUSTER)?,
        cluster_count: 0,
        fs_info_sector: u16_at(boot, OFF_FS_INFO)?,
        ext_flags: u16_at(boot, OFF_EXT_FLAGS)?,
        volume_label: label_at(boot)?,
    };
    validate_fields(&geo, boot)?;
    geo.cluster_count = validate_layout(&geo, boot, dev_blocks)?;
    Ok(geo)
}

fn byte_at(bytes: &[u8], offset: usize) -> u8 {
    bytes.get(offset).copied().unwrap_or(0)
}

/// Reject a boot sector without the 0x55AA signature.
fn check_signature(boot: &[u8]) -> Result<(), FatError> {
    match u16_at(boot, OFF_SIGNATURE) {
        Ok(BOOT_SIGNATURE) => Ok(()),
        _ => Err(FatError::NotFat32("boot signature")),
    }
}

/// Reject any field that cannot belong to a FAT32 volume.
fn validate_fields(geo: &FatGeometry, boot: &[u8]) -> Result<(), FatError> {
    if !geo.bytes_per_sector.is_power_of_two()
        || !(MIN_SECTOR_BYTES..=MAX_SECTOR_BYTES).contains(&geo.bytes_per_sector)
    {
        return Err(FatError::NotFat32("bytes per sector"));
    }
    if !geo.sectors_per_cluster.is_power_of_two() {
        return Err(FatError::NotFat32("sectors per cluster"));
    }
    if geo.reserved_sectors == 0 || geo.num_fats == 0 {
        return Err(FatError::NotFat32("reserved sectors or FAT count"));
    }
    if geo.fat_sectors == 0 {
        return Err(FatError::NotFat32("FAT32 requires a non-zero FAT size"));
    }
    if u16_at(boot, OFF_FAT_SIZE_16)? != 0 || u16_at(boot, OFF_ROOT_ENTRIES)? != 0 {
        return Err(FatError::NotFat32("FAT12/FAT16 volume"));
    }
    if u16_at(boot, OFF_TOTAL_16)? != 0 {
        return Err(FatError::NotFat32("16-bit total sector count"));
    }
    if geo.single_fat() && u32::from(geo.ext_flags & ACTIVE_FAT) >= geo.num_fats {
        return Err(FatError::Corrupt("active FAT out of range"));
    }
    Ok(())
}

/// Check that the regions fit each other and the device; returns the data
/// cluster count.
fn validate_layout(geo: &FatGeometry, boot: &[u8], dev_blocks: u64) -> Result<u32, FatError> {
    let total = u64::from(u32_at(boot, OFF_TOTAL_32)?);
    if total == 0 {
        return Err(FatError::NotFat32("zero total sectors"));
    }
    let fits = total
        .checked_mul(geo.blocks_per_sector())
        .is_some_and(|blocks| blocks <= dev_blocks);
    if !fits {
        return Err(FatError::NotFat32("volume larger than device"));
    }
    let used = u64::from(geo.num_fats)
        .checked_mul(u64::from(geo.fat_sectors))
        .and_then(|fats| fats.checked_add(u64::from(geo.reserved_sectors)))
        .filter(|used| *used < total)
        .ok_or(FatError::NotFat32("geometry overflows the device"))?;
    let count = (total - used) / u64::from(geo.sectors_per_cluster);
    let count = u32::try_from(count)
        .ok()
        .filter(|c| *c <= FAT32_MAX_CLUSTERS)
        .ok_or(FatError::Corrupt("cluster count overflow"))?;
    validate_clusters(geo, count)?;
    Ok(count)
}

/// Check the cluster count against the FAT size and the root cluster.
fn validate_clusters(geo: &FatGeometry, count: u32) -> Result<(), FatError> {
    if count < FAT32_MIN_CLUSTERS {
        return Err(FatError::NotFat32("FAT12/FAT16 cluster count"));
    }
    let slots = u64::from(geo.fat_sectors) * u64::from(geo.bytes_per_sector) / FAT_ENTRY_BYTES;
    if slots < u64::from(count) + u64::from(FIRST_CLUSTER) {
        return Err(FatError::NotFat32("FAT too small for the cluster count"));
    }
    if geo.root_cluster < FIRST_CLUSTER || geo.root_cluster > count + 1 {
        return Err(FatError::Corrupt("root cluster out of range"));
    }
    Ok(())
}

/// Read a little-endian `u16`, rejecting an out-of-range offset.
fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, FatError> {
    let raw = bytes
        .get(offset..offset + 2)
        .ok_or(FatError::NotFat32("short boot sector"))?;
    Ok(u16::from_le_bytes([raw[0], raw[1]]))
}

/// Read a little-endian `u32`, rejecting an out-of-range offset.
fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, FatError> {
    let raw = bytes
        .get(offset..offset + 4)
        .ok_or(FatError::NotFat32("short boot sector"))?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

/// Copy the 11-byte volume label.
fn label_at(bytes: &[u8]) -> Result<[u8; 11], FatError> {
    let mut label = [b' '; 11];
    let raw = bytes
        .get(OFF_VOLUME_LABEL..OFF_VOLUME_LABEL + 11)
        .ok_or(FatError::NotFat32("label"))?;
    label.copy_from_slice(raw);
    Ok(label)
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::fs::fatfs::tests_support::{formatted_image, FAT32_IMAGE_BYTES};

    /// Device blocks of a formatted test volume.
    fn blocks() -> u64 {
        (FAT32_IMAGE_BYTES / 512) as u64
    }

    #[test]
    fn parses_a_mkfs_sector_layout() {
        let image = formatted_image();
        let geo = parse(&image[..512], blocks()).expect("geometry");
        assert_eq!(geo.blocks_per_sector(), 1);
        assert_eq!(geo.cluster_blocks(), 1);
        assert_eq!(geo.cluster_bytes(), 512);
        assert_eq!(geo.root_cluster(), 2);
        assert_eq!(geo.volume_label(), b"LOBSTER    ");
        assert!(geo.cluster_count() >= FAT32_MIN_CLUSTERS);
        assert_eq!(geo.fs_info_block(), Some(1));
        assert_eq!(geo.cluster_block(2), geo.data_start());
        assert_eq!(geo.fat_slot(2), (geo.fat_start(), 8));
    }

    #[test]
    fn rejects_bad_signature() {
        let mut image = formatted_image();
        image[510] = 0;
        assert_eq!(
            parse(&image[..512], blocks()),
            Err(FatError::NotFat32("boot signature"))
        );
    }

    #[test]
    fn rejects_fat12_and_fat16_markers() {
        let mut image = formatted_image();
        image[17..19].copy_from_slice(&512u16.to_le_bytes()); // root entry count
        assert_eq!(
            parse(&image[..512], blocks()),
            Err(FatError::NotFat32("FAT12/FAT16 volume"))
        );
        let mut image = formatted_image();
        image[19..21].copy_from_slice(&64u16.to_le_bytes()); // total sectors 16
        assert_eq!(
            parse(&image[..512], blocks()),
            Err(FatError::NotFat32("16-bit total sector count"))
        );
    }

    #[test]
    fn rejects_bad_geometry() {
        let mut image = formatted_image();
        image[13] = 0; // sectors per cluster
        assert_eq!(
            parse(&image[..512], blocks()),
            Err(FatError::NotFat32("sectors per cluster"))
        );
        let mut image = formatted_image();
        image[13] = 3; // not a power of two
        assert_eq!(
            parse(&image[..512], blocks()),
            Err(FatError::NotFat32("sectors per cluster"))
        );
        let mut image = formatted_image();
        image[11..13].copy_from_slice(&0u16.to_le_bytes()); // bytes per sector 0
        assert_eq!(
            parse(&image[..512], blocks()),
            Err(FatError::NotFat32("bytes per sector"))
        );
        let mut image = formatted_image();
        image[16] = 0; // FAT copy count
        assert_eq!(
            parse(&image[..512], blocks()),
            Err(FatError::NotFat32("reserved sectors or FAT count"))
        );
        let mut image = formatted_image();
        image[36..40].copy_from_slice(&0u32.to_le_bytes()); // FAT size 32
        assert_eq!(
            parse(&image[..512], blocks()),
            Err(FatError::NotFat32("FAT32 requires a non-zero FAT size"))
        );
    }

    #[test]
    fn rejects_volume_larger_than_device() {
        let image = formatted_image();
        assert_eq!(
            parse(&image[..512], 16),
            Err(FatError::NotFat32("volume larger than device"))
        );
    }

    #[test]
    fn rejects_fat16_cluster_count() {
        let mut image = formatted_image();
        // total sectors too small to reach the FAT32 minimum cluster count
        image[32..36].copy_from_slice(&40000u32.to_le_bytes());
        assert_eq!(
            parse(&image[..512], blocks()),
            Err(FatError::NotFat32("FAT12/FAT16 cluster count"))
        );
    }

    #[test]
    fn rejects_root_cluster_out_of_range() {
        let mut image = formatted_image();
        image[44..48].copy_from_slice(&900_000u32.to_le_bytes());
        assert_eq!(
            parse(&image[..512], blocks()),
            Err(FatError::Corrupt("root cluster out of range"))
        );
    }

    #[test]
    fn short_boot_sector_is_rejected() {
        assert_eq!(
            parse(&[0u8; 8], 512),
            Err(FatError::NotFat32("boot signature"))
        );
    }
}
