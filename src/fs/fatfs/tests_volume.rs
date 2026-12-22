//! Volume behaviour tests.

use super::dir::{parse_entry, DIR_ENTRY_SIZE};
use super::{FatError, FatVolume};
use crate::fs::block_dev::BlockDevice;
use crate::fs::block_dev::BlockError;
use crate::fs::fatfs::tests_support::formatted_image;
use alloc::vec;
use alloc::vec::Vec;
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

    fn flush(&self) -> Result<(), BlockError> {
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
    let mut vol = FatVolume::mount(&disk, 0).expect("mount");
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
    let image = vol
        .dir_block(vol.geo.cluster_block(cluster))
        .expect("read dir cluster");
    parse_entry(&image[DIR_ENTRY_SIZE..2 * DIR_ENTRY_SIZE])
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
