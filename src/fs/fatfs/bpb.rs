//! FAT32 BIOS Parameter Block (BPB) parsing and validation.
//!
//! Everything is read from the boot sector through bounds-checked helper
//! functions, so a corrupt or foreign sector yields `NotFat32` instead of a
//! panic.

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
const MIN_SECTOR_BYTES: u16 = 512;
const MAX_SECTOR_BYTES: u16 = 4096;
/// Minimum cluster count that distinguishes FAT32 from FAT12/FAT16.
const FAT32_MIN_CLUSTERS: u32 = 65525;
/// Value of the boot-sector signature, read as a little-endian u16 from the
/// on-disk bytes `55 AA` at offset 510-511.
const BOOT_SIGNATURE: u16 = 0xAA55;
/// Cluster numbers 0 and 1 are reserved; data clusters start at 2.
const FIRST_CLUSTER: u32 = 2;

/// Geometry of a validated FAT32 volume, in whole sectors and clusters.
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
    volume_label: [u8; 11],
}

impl FatGeometry {
    /// Bytes in one sector (always 512 in the shipped volumes).
    pub(super) fn sector_bytes(&self) -> usize {
        self.bytes_per_sector as usize
    }

    /// Device (512-byte) blocks spanned by one BPB sector.
    pub(super) fn dev_blocks_per_sector(&self) -> usize {
        self.bytes_per_sector as usize / 512
    }

    /// Sectors in one cluster.
    pub(super) fn cluster_sectors(&self) -> usize {
        self.sectors_per_cluster as usize
    }

    /// Bytes in one cluster.
    pub(super) fn cluster_bytes(&self) -> usize {
        (self.sectors_per_cluster * self.bytes_per_sector) as usize
    }

    /// First cluster of the volume (the root directory on FAT32).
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

    /// Volume-relative sector holding the first FAT.
    pub(super) fn fat_start(&self) -> u64 {
        self.reserved_sectors as u64
    }

    /// Sectors in one FAT copy.
    pub(super) fn fat_sectors(&self) -> u32 {
        self.fat_sectors
    }

    /// Number of FAT copies on the volume.
    pub(super) fn fat_copies(&self) -> u32 {
        self.num_fats
    }

    /// Volume-relative sector where the data region starts.
    pub(super) fn data_start(&self) -> u64 {
        self.reserved_sectors as u64 + self.num_fats as u64 * self.fat_sectors as u64
    }

    /// Volume-relative sector of cluster number `cluster`.
    pub(super) fn cluster_sector(&self, cluster: u32) -> u64 {
        self.data_start() + (cluster - FIRST_CLUSTER) as u64 * self.sectors_per_cluster as u64
    }

    /// First FAT sector and byte offset holding the FAT slot of `cluster`.
    pub(super) fn fat_slot(&self, cluster: u32) -> (u64, usize) {
        let sector = self.fat_start() + (cluster as u64 * 4) / self.bytes_per_sector as u64;
        let offset = (cluster as usize * 4) % self.bytes_per_sector as usize;
        (sector, offset)
    }

    /// Volume-relative FSInfo sector.
    pub(super) fn fs_info_sector(&self) -> u16 {
        self.fs_info_sector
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
    let geometry = FatGeometry {
        bytes_per_sector: u16_at(boot, OFF_BYTES_PER_SECTOR)? as u32,
        sectors_per_cluster: boot.get(OFF_SECTORS_PER_CLUSTER).copied().unwrap_or(0) as u32,
        reserved_sectors: u16_at(boot, OFF_RESERVED_SECTORS)? as u32,
        num_fats: boot.get(OFF_NUM_FATS).copied().unwrap_or(0) as u32,
        fat_sectors: u32_at(boot, OFF_FAT_SIZE_32)?,
        root_cluster: u32_at(boot, OFF_ROOT_CLUSTER)?,
        cluster_count: 0,
        fs_info_sector: u16_at(boot, OFF_FS_INFO)?,
        volume_label: label_at(boot)?,
    };
    validate(&geometry, boot, dev_blocks)?;
    let cluster_count = cluster_count(&geometry, boot, dev_blocks)?;
    Ok(FatGeometry {
        cluster_count,
        ..geometry
    })
}

/// Reject a boot sector without the 0x55AA signature.
fn check_signature(boot: &[u8]) -> Result<(), FatError> {
    match u16_at(boot, OFF_SIGNATURE) {
        Ok(BOOT_SIGNATURE) => Ok(()),
        _ => Err(FatError::NotFat32("boot signature")),
    }
}

/// Reject anything that is not a usable FAT32 geometry.
fn validate(geo: &FatGeometry, boot: &[u8], dev_blocks: u64) -> Result<(), FatError> {
    if !is_power_of_two(geo.bytes_per_sector)
        || geo.bytes_per_sector < MIN_SECTOR_BYTES as u32
        || geo.bytes_per_sector > MAX_SECTOR_BYTES as u32
    {
        return Err(FatError::NotFat32("bytes per sector"));
    }
    if geo.sectors_per_cluster == 0 || !is_power_of_two(geo.sectors_per_cluster) {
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
    let total = total_sectors(boot)?;
    if total == 0 {
        return Err(FatError::NotFat32("zero total sectors"));
    }
    if total as u64 > dev_blocks {
        return Err(FatError::NotFat32("volume larger than device"));
    }
    Ok(())
}

/// Data cluster count of a validated volume.
fn cluster_count(geo: &FatGeometry, boot: &[u8], dev_blocks: u64) -> Result<u32, FatError> {
    let total = total_sectors(boot)? as u64;
    let used = geo.reserved_sectors as u64 + geo.num_fats as u64 * geo.fat_sectors as u64;
    if used >= total || used > dev_blocks {
        return Err(FatError::NotFat32("geometry overflows the device"));
    }
    let count = (total - used) / geo.sectors_per_cluster as u64;
    if count < FAT32_MIN_CLUSTERS as u64 {
        return Err(FatError::NotFat32("FAT12/FAT16 cluster count"));
    }
    if geo.root_cluster < FIRST_CLUSTER || geo.root_cluster as u64 > count + 1 {
        return Err(FatError::Corrupt("root cluster out of range"));
    }
    u32::try_from(count).map_err(|_| FatError::Corrupt("cluster count overflow"))
}

/// Total sector count of the volume (32-bit field only on FAT32).
fn total_sectors(boot: &[u8]) -> Result<u32, FatError> {
    u32_at(boot, OFF_TOTAL_32)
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

/// True for a non-zero power of two.
fn is_power_of_two(value: u32) -> bool {
    value != 0 && value & (value - 1) == 0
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
        assert_eq!(geo.sector_bytes(), 512);
        assert_eq!(geo.cluster_sectors(), 1);
        assert_eq!(geo.cluster_bytes(), 512);
        assert_eq!(geo.root_cluster(), 2);
        assert_eq!(geo.volume_label(), b"LOBSTER    ");
        assert!(geo.cluster_count() >= FAT32_MIN_CLUSTERS);
        assert_eq!(geo.fs_info_sector(), 1);
        assert_eq!(geo.cluster_sector(2), geo.data_start());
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
