//! Test-only helpers shared by the `fatfs` unit tests: an in-RAM block device,
//! a self-contained formatter that lays out a minimal valid FAT32 volume (the
//! same geometry as `mkfs.fat -F 32 -S 512 -s 1 -n LOBSTER`) and a loader for
//! the small committed sparse fixtures.

use alloc::vec;
use alloc::vec::Vec;

use super::FatError;

/// Bytes in a formatted test volume (FAT32 needs >= 65525 clusters).
pub(super) const FAT32_IMAGE_BYTES: usize = 34 * 1024 * 1024;

/// Sectors per cluster of the formatted volumes.
pub(super) const SECTORS_PER_CLUSTER: usize = 1;

/// Reserved sector count of the formatted volumes.
pub(super) const RESERVED_SECTORS: usize = 32;

/// Cluster number of the root directory.
pub(super) const ROOT_CLUSTER: u32 = 2;

/// Minimum cluster count that makes a volume FAT32.
pub(super) const FAT32_MIN_CLUSTERS: usize = 65525;

/// Magic at the start of a sparse fixture file.
pub(super) const FIXTURE_MAGIC: &[u8; 7] = b"FATFX01";

/// Length of a sparse fixture header (magic + sizes + chunk list length).
pub(super) const FIXTURE_HEADER_LEN: usize = 7 + 8 + 4 + 4;

/// Sectors in one device block.
const BLOCK: usize = 512;

/// End-of-chain marker written into the FAT.
const EOC: u32 = 0x0FFF_FFFF;

/// Lay out a valid FAT32 volume in `bytes` (assumed zeroed on entry).
pub(super) fn format_fat32(bytes: &mut [u8]) {
    let total = bytes.len() / BLOCK;
    assert!(total >= 68000, "FAT32 needs at least 65525 clusters");
    let fat_sectors = fat_sectors_for(total);
    let clusters = (total - RESERVED_SECTORS - 2 * fat_sectors) / SECTORS_PER_CLUSTER;
    assert!(
        clusters >= FAT32_MIN_CLUSTERS,
        "FAT32 needs at least 65525 clusters"
    );
    write_boot_sector(bytes, total, fat_sectors);
    write_fat(bytes, fat_sectors);
    write_fs_info(bytes, clusters);
    write_root_directory(bytes, fat_sectors);
}

/// Solve for the FAT size that matches the cluster count of `total` sectors.
fn fat_sectors_for(total: usize) -> usize {
    let mut fat = 1usize;
    loop {
        let clusters = total - RESERVED_SECTORS - 2 * fat;
        let next = (clusters + 2).div_ceil(BLOCK / 4);
        if next == fat {
            return fat;
        }
        fat = next;
    }
}

/// Write the BPB boot sector, its backup and the 0x55AA signature.
fn write_boot_sector(bytes: &mut [u8], total: usize, fat_sectors: usize) {
    let mut boot = [0u8; BLOCK];
    boot[0..3].copy_from_slice(&[0xEB, 0x00, 0x90]);
    boot[3..11].copy_from_slice(b"mkfs.fat");
    boot[11..13].copy_from_slice(&(BLOCK as u16).to_le_bytes());
    boot[13] = SECTORS_PER_CLUSTER as u8;
    boot[14..16].copy_from_slice(&(RESERVED_SECTORS as u16).to_le_bytes());
    boot[16] = 2; // FAT copies
    boot[17..19].copy_from_slice(&0u16.to_le_bytes()); // root entry count
    boot[19..21].copy_from_slice(&0u16.to_le_bytes()); // total sectors 16
    boot[21] = 0xF8;
    boot[22..24].copy_from_slice(&0u16.to_le_bytes()); // FAT size 16
    boot[24..26].copy_from_slice(&63u16.to_le_bytes()); // sectors per track
    boot[26..28].copy_from_slice(&255u16.to_le_bytes()); // heads
    boot[28..32].copy_from_slice(&0u32.to_le_bytes()); // hidden sectors
    boot[32..36].copy_from_slice(&(total as u32).to_le_bytes());
    boot[36..40].copy_from_slice(&(fat_sectors as u32).to_le_bytes());
    boot[40..42].copy_from_slice(&0u16.to_le_bytes()); // ext flags
    boot[42..44].copy_from_slice(&0u16.to_le_bytes()); // FS version
    boot[44..48].copy_from_slice(&ROOT_CLUSTER.to_le_bytes());
    boot[48..50].copy_from_slice(&1u16.to_le_bytes()); // FSInfo sector
    boot[50..52].copy_from_slice(&6u16.to_le_bytes()); // backup boot sector
    boot[64] = 0x80; // drive number
    boot[66] = 0x29; // extended boot signature
    boot[67..71].copy_from_slice(&0x1234_5678u32.to_le_bytes()); // volume id
    boot[71..82].copy_from_slice(b"LOBSTER    ");
    boot[82..90].copy_from_slice(b"FAT32   ");
    boot[510..512].copy_from_slice(&0xAA55u16.to_le_bytes());
    bytes[..BLOCK].copy_from_slice(&boot);
    let backup = 6 * BLOCK; // backup boot sector
    bytes[backup..backup + BLOCK].copy_from_slice(&boot);
}

/// Write both FAT copies: entries 0/1 reserved, the root cluster terminated.
fn write_fat(bytes: &mut [u8], fat_sectors: usize) {
    let start = RESERVED_SECTORS * BLOCK;
    for copy in 0..2 {
        let base = start + copy * fat_sectors * BLOCK;
        bytes[base..base + 4].copy_from_slice(&0x0FFF_FFF8u32.to_le_bytes());
        bytes[base + 4..base + 8].copy_from_slice(&EOC.to_le_bytes());
        bytes[base + 8..base + 12].copy_from_slice(&0x0FFF_FFF8u32.to_le_bytes());
        // FAT[2]: root cluster is EOC
    }
}

/// Write the FSInfo sector and its backup with mkfs-compatible contents.
fn write_fs_info(bytes: &mut [u8], clusters: usize) {
    let mut sector = [0u8; BLOCK];
    sector[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    sector[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    sector[488..492].copy_from_slice(&((clusters - 1) as u32).to_le_bytes());
    sector[492..496].copy_from_slice(&ROOT_CLUSTER.to_le_bytes());
    sector[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());
    for sector_index in [1usize, 7usize] {
        let at = sector_index * BLOCK;
        bytes[at..at + BLOCK].copy_from_slice(&sector);
    }
}

/// Put the volume label in the root directory; everything else stays zeroed.
fn write_root_directory(bytes: &mut [u8], fat_sectors: usize) {
    let entry = &mut bytes[root_offset(fat_sectors)..root_offset(fat_sectors) + 32];
    entry[0..11].copy_from_slice(b"LOBSTER    ");
    entry[11] = 0x08; // volume label
}

/// Byte offset of the root directory (cluster 2).
fn root_offset(fat_sectors: usize) -> usize {
    (RESERVED_SECTORS + 2 * fat_sectors) * BLOCK + (ROOT_CLUSTER - 2) as usize * BLOCK
}

/// A freshly formatted volume image.
pub(super) fn formatted_image() -> Vec<u8> {
    let mut image = vec![0u8; FAT32_IMAGE_BYTES];
    format_fat32(&mut image);
    image
}

/// Load a sparse committed fixture (header + chunk list) into a full image.
pub(super) fn expand_fixture(fixture: &[u8]) -> Result<Vec<u8>, FatError> {
    assert_eq!(&fixture[..7], FIXTURE_MAGIC, "fixture magic");
    let total = usize::try_from(u64::from_le_bytes(
        fixture[8..16]
            .try_into()
            .map_err(|_| FatError::Corrupt("fixture size"))?,
    ))
    .map_err(|_| FatError::Corrupt("fixture size"))?;
    let chunk = u32::from_le_bytes(
        fixture[16..20]
            .try_into()
            .map_err(|_| FatError::Corrupt("fixture chunk"))?,
    ) as usize;
    let count = u32::from_le_bytes(
        fixture[20..24]
            .try_into()
            .map_err(|_| FatError::Corrupt("fixture count"))?,
    ) as usize;
    let mut image = vec![0u8; total];
    let mut pos = FIXTURE_HEADER_LEN;
    for _ in 0..count {
        let index = u32::from_le_bytes(
            fixture[pos..pos + 4]
                .try_into()
                .map_err(|_| FatError::Corrupt("fixture index"))?,
        ) as usize;
        image[index * chunk..(index + 1) * chunk]
            .copy_from_slice(&fixture[pos + 4..pos + 4 + chunk]);
        pos += 4 + chunk;
    }
    Ok(image)
}
