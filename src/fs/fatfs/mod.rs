//! FAT32 read/write volume driver (`roadmap O6.2`).
//!
//! This module provides a self-contained `FatVolume` that mounts a FAT32
//! partition on any `BlockDevice` and supports reading, creating, overwriting,
//! deleting and renaming files and directories, including long file names.
//!
//! The implementation is written for `#![no_std]` + `alloc` and is fully
//! host-testable via an in-memory `BlockDevice`.

// Held back while this driver is being changed; prune its uncalled items with the ADR 0003 step K5 VFS work.
#![allow(dead_code)]

mod bpb;
mod dir;
mod fat;
mod names;
mod path;
mod tests_support;
mod volume;

use alloc::string::String;

pub use volume::FatVolume;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FatError {
    Io,
    NotFat32(&'static str),
    Corrupt(&'static str),
    NotFound,
    NotADirectory,
    IsADirectory,
    AlreadyExists,
    DirectoryNotEmpty,
    InvalidName,
    NoSpace,
    /// A single write would exceed the FAT32 4 GiB per-file size limit.
    FileTooLarge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FatTimestamp {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FatEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u32,
    pub modified: FatTimestamp,
}

#[cfg(test)]
mod tests {
    use super::dir::DIR_ENTRY_SIZE;
    use super::*;
    use crate::fs::block_dev::{BlockDevice, BlockError};
    use crate::fs::fatfs::tests_support::formatted_image;
    use alloc::vec::Vec;
    use core::cell::RefCell;

    struct RamDisk(RefCell<Vec<u8>>);
    impl RamDisk {
        fn new(image: Vec<u8>) -> Self {
            RamDisk(RefCell::new(image))
        }
    }
    impl BlockDevice for RamDisk {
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
            "fatfs-test-ram-disk"
        }
    }

    #[test]
    fn mount_valid_volume() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let vol = FatVolume::mount(&disk, 0).expect("mount");
        assert_eq!(vol.label(), "LOBSTER");
        assert_eq!(vol.cluster_size(), 512);
    }

    #[test]
    fn read_root_dir() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        let entries = vol.read_dir("/").expect("read_dir");
        assert!(entries.is_empty());
    }

    #[test]
    fn stat_file() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        let entry = vol.stat("/").expect("stat root");
        assert!(entry.is_dir);
        assert_eq!(entry.name, "");
    }

    #[test]
    fn write_read_round_trip() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.write_file("/hello.txt", b"world").expect("write");
        let data = vol.read_file("/hello.txt").expect("read");
        assert_eq!(&data, b"world");
    }

    #[test]
    fn overwrite_replaces() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.write_file("/f.txt", b"old").expect("write1");
        vol.write_file("/f.txt", b"new").expect("write2");
        let data = vol.read_file("/f.txt").expect("read");
        assert_eq!(&data, b"new");
    }

    #[test]
    fn lowercase_8_3_name_writes_case_bits_without_lfn() {
        // All-lowercase 8.3 names are stored as a short entry with NT case
        // bits (no LFN), so they round-trip with their original case.
        let image = formatted_image();
        let disk = RamDisk::new(image);
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("mount");
            vol.write_file("/one.bin", b"data").expect("write");
            vol.flush().expect("flush");
        }
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("remount");
            let root = vol.read_dir("/").expect("read_dir");
            assert!(root.iter().any(|e| e.name == "one.bin"), "{root:?}");
            assert!(!root.iter().any(|e| e.name == "ONE.BIN"));
            let st = vol.stat("/one.bin").expect("stat one.bin");
            assert_eq!(st.size, 4);
            assert_eq!(&vol.read_file("/one.bin").expect("read"), b"data");
        }
    }

    #[test]
    fn create_and_remove_dir() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.create_dir("/sub").expect("mkdir");
        let entries = vol.read_dir("/").expect("read_dir");
        assert!(entries.iter().any(|e| e.name == "sub"));
        vol.remove("/sub").expect("remove");
        assert_eq!(vol.stat("/sub"), Err(FatError::NotFound));
    }

    #[test]
    fn remove_non_empty_dir_fails() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.create_dir("/sub").expect("mkdir");
        vol.write_file("/sub/file.txt", b"x").expect("write");
        assert_eq!(vol.remove("/sub"), Err(FatError::DirectoryNotEmpty));
    }

    #[test]
    fn rename_file() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.write_file("/a.txt", b"data").expect("write");
        vol.rename("/a.txt", "/b.txt").expect("rename");
        assert_eq!(vol.read_file("/b.txt").unwrap(), b"data");
        assert_eq!(vol.read_file("/a.txt"), Err(FatError::NotFound));
    }

    #[test]
    fn rename_dir_updates_dotdot() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.create_dir("/old").expect("mkdir");
        vol.write_file("/old/inner.txt", b"hi").expect("write");
        vol.rename("/old", "/new").expect("rename");
        let data = vol.read_file("/new/inner.txt").unwrap();
        assert_eq!(&data, b"hi");
        assert_eq!(vol.stat("/old"), Err(FatError::NotFound));
    }

    #[test]
    fn error_kinds() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.create_dir("/docs").expect("mkdir");
        assert_eq!(vol.create_dir("/docs"), Err(FatError::AlreadyExists));
        assert_eq!(vol.write_file("/docs", b"x"), Err(FatError::IsADirectory));
        vol.write_file("/docs/inner.txt", b"hi").expect("write");
        assert_eq!(vol.remove("/docs"), Err(FatError::DirectoryNotEmpty));
        vol.remove("/docs/inner.txt").expect("remove file");
        assert_eq!(vol.remove("/docs"), Ok(()));
        assert_eq!(vol.remove("/nope.txt"), Err(FatError::NotFound));
        vol.write_file("/README.TXT", b"data").expect("write");
        assert_eq!(
            vol.write_file("/README.TXT/x", b"x"),
            Err(FatError::NotADirectory)
        );
        assert_eq!(
            vol.write_file("/nodir/x.txt", b"x"),
            Err(FatError::NotFound)
        );
        assert_eq!(
            vol.write_file("/bad:name.txt", b"x"),
            Err(FatError::InvalidName)
        );
        assert_eq!(vol.create_dir("/trailing."), Err(FatError::InvalidName));
        vol.write_file("/one.bin", b"x").expect("create");
        assert_eq!(vol.write_file("/one.bin", b"y"), Ok(())); // replace
        assert_eq!(vol.read_file("/one.bin"), Ok(b"y".to_vec()));
    }

    #[test]
    fn free_clusters_reflects_allocations() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        let before = vol.free_clusters().expect("free");
        vol.write_file("/f.bin", &vec![0xAA; 100_000])
            .expect("write");
        let after = vol.free_clusters().expect("free2");
        assert!(after < before);
    }

    #[test]
    fn flush_persists() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("mount");
            vol.write_file("/persist.txt", b"data").expect("write");
            vol.flush().expect("flush");
        }
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("remount");
            let data = vol.read_file("/persist.txt").expect("read");
            assert_eq!(&data, b"data");
        }
    }

    #[test]
    fn read_file_on_dir_is_error() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        assert_eq!(vol.read_file("/"), Err(FatError::IsADirectory));
    }

    #[test]
    fn long_names_preserved() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        let long = "A very long file name that needs several LFN entries.markdown";
        vol.write_file(&format!("/{long}"), b"content")
            .expect("write");
        let data = vol.read_file(&format!("/{long}")).expect("read");
        assert_eq!(&data, b"content");
        let entries = vol.read_dir("/").expect("read_dir");
        assert!(entries.iter().any(|e| e.name == long));
    }

    #[test]
    fn case_insensitive_lookup() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.write_file("/Hello.TXT", b"x").expect("write");
        let data = vol.read_file("/hello.txt").expect("read");
        assert_eq!(&data, b"x");
        let entry = vol.stat("/HELLO.TXT").expect("stat");
        assert_eq!(entry.name, "Hello.TXT");
    }

    #[test]
    fn dir_growth_past_one_cluster() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        let mut vol = FatVolume::mount(&disk, 0).expect("mount");
        vol.create_dir("/many").expect("mkdir");
        for i in 0..200 {
            vol.write_file(&format!("/many/f{i:03}.bin"), &[i as u8; 100])
                .expect("write");
        }
        let entries = vol.read_dir("/many").expect("read_dir");
        assert_eq!(entries.len(), 200);
    }

    #[test]
    fn grown_directory_lists_all_entries_and_has_no_zero_gap() {
        // Enough long-named files to spill the directory into a third cluster,
        // then remount: every entry must be listed and no 0x00 slot may appear
        // before the last used one (a premature end-of-directory).
        let image = formatted_image();
        let disk = RamDisk::new(image);
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("mount");
            vol.create_dir("/many").expect("mkdir");
            for i in 0..12usize {
                let name = format!("/many/g{:03} with a long name.bin", i);
                vol.write_file(&name, &[i as u8; 8])
                    .unwrap_or_else(|_| panic!("write {name}"));
            }
            vol.flush().expect("flush");
        }
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("remount");
            let many = vol.read_dir("/many").expect("read_dir");
            assert_eq!(many.len(), 12, "all grown entries must be listed: {many:?}");
            let parent = vol.dir_cluster_of("/many").expect("cluster of /many");
            let chain = super::fat::walk_chain(
                vol.dev,
                &vol.geo,
                vol.start_lba,
                &mut vol.fat,
                &vol.pending,
                parent,
            )
            .expect("walk /many");
            let epc = vol.geo.cluster_bytes() / DIR_ENTRY_SIZE;
            let mut slot = 0usize;
            let mut last_used: Option<usize> = None;
            let mut zero_before_last = false;
            for cluster in &chain {
                let sector = vol.geo.cluster_sector(*cluster);
                let dev_lba = vol.start_lba + sector * vol.geo.dev_blocks_per_sector() as u64;
                let mut buf = vec![0u8; vol.geo.cluster_bytes()];
                vol.dev
                    .read_blocks(
                        dev_lba,
                        &mut buf,
                        vol.geo.cluster_sectors() * vol.geo.dev_blocks_per_sector(),
                    )
                    .expect("read dir cluster");
                for idx in 0..epc {
                    let off = idx * DIR_ENTRY_SIZE;
                    let b = buf[off];
                    if b != 0x00 && b != 0xE5 {
                        last_used = Some(slot);
                    } else if b == 0x00 {
                        if let Some(lu) = last_used {
                            if slot < lu {
                                zero_before_last = true;
                            }
                        }
                    }
                    slot += 1;
                }
            }
            assert!(
                !zero_before_last,
                "0x00 gap before last used directory entry"
            );
        }
    }

    #[test]
    fn multiple_write_ops_then_flush_then_remount() {
        let image = formatted_image();
        let disk = RamDisk::new(image);
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("mount");
            vol.create_dir("/newdir").expect("mkdir");
            vol.create_dir("/newdir/sub").expect("mkdir");
            vol.write_file("/newdir/sub/long.txt", b"data")
                .expect("write");
            vol.write_file("/tiny.bin", b"x").expect("write");
            vol.remove("/tiny.bin").expect("remove");
            vol.flush().expect("flush");
        }
        {
            let mut vol = FatVolume::mount(&disk, 0).expect("remount");
            let data = vol.read_file("/newdir/sub/long.txt").expect("read");
            assert_eq!(&data, b"data");
            assert_eq!(vol.stat("/tiny.bin"), Err(FatError::NotFound));
        }
    }
}
