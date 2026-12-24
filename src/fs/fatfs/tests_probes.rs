//! The critic's probes (findings B1, M1-M8) as tests.

use super::dir::build_entry_set;
use super::tests_disk::{assert_clean, cluster_offset, set_fat, snapshot, TestDisk, BLOCK};
use super::{FatError, FatTimestamp, FatVolume};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const ENTRY: usize = 32;
const ATTR_LFN: u8 = 0x0F;
const EOC: u32 = 0x0FFF_FFFF;

/// Raw 32-byte slots of a one-cluster directory.
fn raw_slots(image: &[u8], cluster: u32) -> Vec<Vec<u8>> {
    let at = cluster_offset(image, cluster);
    image[at..at + BLOCK]
        .chunks(ENTRY)
        .map(<[u8]>::to_vec)
        .collect()
}

/// Live short names stored in the root directory's first cluster.
fn root_short_names(disk: &TestDisk) -> Vec<Vec<u8>> {
    raw_slots(&disk.image(), 2)
        .iter()
        .filter(|s| s[0] != 0 && s[0] != 0xE5 && s[11] != ATTR_LFN && s[11] != 0x08)
        .map(|s| s[..11].to_vec())
        .collect()
}

#[test]
fn b1_power_cut_during_overwrite_keeps_old_or_new() {
    let old = vec![b'O'; 2048];
    let new = vec![b'N'; 2048];
    let base = {
        let disk = TestDisk::formatted();
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        vol.write_file("/save.txt", &old).unwrap();
        vol.flush().unwrap();
        disk.image()
    };
    for cut in 0..64 {
        let disk = TestDisk::new(base.clone());
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        vol.write_file("/save.txt", &new).unwrap();
        disk.cut_after.set(cut);
        let flushed = vol.flush();
        disk.heal();
        let got = FatVolume::mount(&disk, 0).unwrap().read_file("/save.txt");
        let got = got.unwrap_or_else(|e| panic!("cut {cut}: {e:?}"));
        assert!(got == old || got == new, "cut {cut}: len {}", got.len());
        if flushed.is_ok() {
            return;
        }
    }
    panic!("flush never completed");
}

#[test]
fn m1_flush_retry_after_io_error_finishes_the_job() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/a.txt", b"data").unwrap();
    disk.cut_after.set(0);
    assert_eq!(vol.flush(), Err(FatError::Io));
    disk.heal();
    assert_eq!(vol.unmount(), Ok(()));
    let mut again = FatVolume::mount(&disk, 0).unwrap();
    assert_eq!(again.read_file("/a.txt"), Ok(b"data".to_vec()));
    assert_clean(&disk, "retry");
}

fn assert_boot_untouched(fs_info: u16) {
    let disk = TestDisk::formatted();
    disk.patch(48, &fs_info.to_le_bytes());
    let boot = disk.image()[..BLOCK].to_vec();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/a.txt", b"data").unwrap();
    vol.unmount().unwrap();
    assert_eq!(
        &disk.image()[..BLOCK],
        &boot[..],
        "boot sector, FSInfo={fs_info}"
    );
    assert_eq!(vol.read_file("/a.txt"), Ok(b"data".to_vec()));
}

#[test]
fn m2_fsinfo_none_markers_are_skipped() {
    assert_boot_untouched(0);
    assert_boot_untouched(0xFFFF);
}

#[test]
fn m2_fsinfo_pointing_into_data_is_not_written() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/KEEP.BIN", &[b'K'; 512]).unwrap();
    vol.flush().unwrap();
    let image = disk.image();
    let slots = raw_slots(&image, 2);
    let slot = slots
        .iter()
        .find(|s| s.starts_with(b"KEEP    BIN"))
        .unwrap();
    let cluster = u32::from(u16::from_le_bytes([slot[26], slot[27]]));
    let sector = (cluster_offset(&image, cluster) / BLOCK) as u16;
    disk.patch(48, &sector.to_le_bytes());
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/other.bin", b"x").unwrap();
    vol.unmount().unwrap();
    assert_eq!(vol.read_file("/KEEP.BIN"), Ok(vec![b'K'; 512]));
}

#[test]
fn m3_long_name_spanning_three_clusters_deletes_completely() {
    let disk = TestDisk::formatted();
    let long = "n".repeat(255);
    let ts = FatTimestamp::default();
    let set = build_entry_set(&long, b"NNNNNN~1   ", 0x20, 0, 0, 0, &ts);
    assert_eq!(set.len(), 21);
    set_fat(&disk, 2, 3);
    set_fat(&disk, 3, 4);
    set_fat(&disk, 4, EOC);
    disk.patch(BLOCK + 488, &[0xFF; 4]); // free count unknown
                                         // Slots 1..15 are deleted entries, the set starts at slot 15.
    let base = cluster_offset(&disk.image(), 2);
    for slot in 1..15 {
        disk.patch(base + slot * ENTRY, &[0xE5]);
    }
    for (i, entry) in set.iter().enumerate() {
        disk.patch(base + (15 + i) * ENTRY, &entry.bytes);
    }
    assert_clean(&disk, "span3-before");
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.remove(&format!("/{long}")).unwrap();
    vol.unmount().unwrap();
    assert!(vol.read_dir("/").unwrap().is_empty());
    assert_clean(&disk, "span3-after");
}

#[test]
fn m3_remove_255_char_name_after_other_entries() {
    for before in [5, 6] {
        let disk = TestDisk::formatted();
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        for i in 0..before {
            vol.write_file(&format!("/p{i}"), b"x").unwrap();
        }
        let name = format!("/{}", "n".repeat(255));
        vol.write_file(&name, b"x").unwrap();
        assert_eq!(vol.remove(&name), Ok(()));
        vol.unmount().unwrap();
        assert_eq!(vol.read_dir("/").unwrap().len(), before);
        assert_clean(&disk, "long-remove");
    }
}

#[test]
fn m4_short_names_are_unique_in_all_branches() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    let names = [
        // A name that is taken as an alias would be the same file, so the
        // explicit ones come first.
        "/FOOBAR~1.TXT",
        "/Foo Bar.txt",
        "/a.txt",
        "/a .txt",
        "/B C",
        "/bc",
        "/HIDDEN~1",
        "/.hidden",
    ];
    for name in names {
        vol.write_file(name, name.as_bytes()).unwrap();
    }
    vol.unmount().unwrap();
    let mut shorts = root_short_names(&disk);
    let total = shorts.len();
    shorts.sort();
    shorts.dedup();
    assert_eq!(shorts.len(), total, "duplicate short names");
    assert_eq!(total, names.len());
    assert!(shorts
        .iter()
        .all(|s| s[..8].iter().all(|b| !b.is_ascii_lowercase())));
    for name in names {
        assert_eq!(vol.read_file(name), Ok(name.as_bytes().to_vec()), "{name}");
    }
    assert_clean(&disk, "short-names");
}

#[test]
fn m4_names_with_spaces_get_a_long_name_and_a_numeric_tail() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/a b.txt", b"x").unwrap();
    vol.flush().unwrap();
    assert_eq!(root_short_names(&disk), vec![b"AB~1    TXT".to_vec()]);
    assert!(raw_slots(&disk.image(), 2)
        .iter()
        .any(|s| s[11] == ATTR_LFN));
}

#[test]
fn m5_4096_byte_sectors_flush_and_read_back() {
    let disk = TestDisk::new(image_4k());
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.create_dir("/dir").unwrap();
    vol.write_file("/dir/a.txt", b"data").unwrap();
    assert_eq!(vol.unmount(), Ok(()));
    let mut again = FatVolume::mount(&disk, 0).unwrap();
    assert_eq!(again.read_file("/dir/a.txt"), Ok(b"data".to_vec()));
    assert_clean(&disk, "4kn");
}

/// A minimal volume with 4096-byte sectors and one sector per cluster.
fn image_4k() -> Vec<u8> {
    let (bps, fat, clusters) = (4096usize, 65usize, 65600usize);
    let total = 32 + 2 * fat + clusters;
    let mut img = vec![0u8; total * bps];
    img[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    img[11..13].copy_from_slice(&4096u16.to_le_bytes());
    img[13] = 1;
    img[14..16].copy_from_slice(&32u16.to_le_bytes());
    img[16] = 2;
    img[21] = 0xF8;
    img[32..36].copy_from_slice(&(total as u32).to_le_bytes());
    img[36..40].copy_from_slice(&(fat as u32).to_le_bytes());
    img[44..48].copy_from_slice(&2u32.to_le_bytes());
    img[48..50].copy_from_slice(&1u16.to_le_bytes());
    img[50..52].copy_from_slice(&6u16.to_le_bytes());
    img[66] = 0x29;
    img[71..82].copy_from_slice(b"NO NAME    ");
    img[82..90].copy_from_slice(b"FAT32   ");
    img[510..512].copy_from_slice(&[0x55, 0xAA]);
    let boot = img[..bps].to_vec();
    img[6 * bps..7 * bps].copy_from_slice(&boot);
    img[bps..bps + 4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    img[bps + 484..bps + 488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    img[bps + 488..bps + 496].copy_from_slice(&[0xFF; 8]);
    img[bps + 508..bps + 512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());
    for copy in 0..2 {
        let at = (32 + copy * fat) * bps;
        for i in 0..3 {
            img[at + i * 4..at + i * 4 + 4].copy_from_slice(&EOC.to_le_bytes());
        }
    }
    img
}

#[test]
fn m6_fat_too_small_for_cluster_count_is_rejected() {
    let disk = TestDisk::formatted();
    disk.patch(36, &1u32.to_le_bytes());
    assert!(matches!(
        FatVolume::mount(&disk, 0),
        Err(FatError::NotFat32(_) | FatError::Corrupt(_))
    ));
}

#[test]
fn m7_dotdot_cycle_is_reported_and_returns() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let disk = TestDisk::formatted();
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        for dir in ["/a", "/a/b", "/c"] {
            vol.create_dir(dir).unwrap();
        }
        let a = vol.dir_cluster_of("/a").unwrap();
        let b = vol.dir_cluster_of("/a/b").unwrap();
        vol.unmount().unwrap();
        // Corrupt: the ".." of /a points at /a/b, so a <-> b is a cycle.
        let at = cluster_offset(&disk.image(), a) + ENTRY + 26;
        disk.patch(at, &(b as u16).to_le_bytes());
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        let _ = tx.send(vol.rename("/c", "/a/b/c"));
    });
    let result = rx.recv_timeout(std::time::Duration::from_secs(10));
    assert!(
        matches!(result, Ok(Err(FatError::Corrupt(_)))),
        "{result:?}"
    );
}

#[test]
fn m7_directory_chain_loop_is_reported() {
    let disk = TestDisk::formatted();
    // Fill the root cluster with deleted slots so the scan follows the chain.
    let base = cluster_offset(&disk.image(), 2);
    for slot in 1..16 {
        disk.patch(base + slot * ENTRY, &[0xE5]);
    }
    set_fat(&disk, 2, 2);
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    assert!(matches!(vol.read_dir("/"), Err(FatError::Corrupt(_))));
}

#[test]
fn m8_huge_size_field_is_corrupt_not_an_allocation() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/A.BIN", b"x").unwrap();
    vol.flush().unwrap();
    let at = cluster_offset(&disk.image(), 2) + ENTRY + 28;
    disk.patch(at, &u32::MAX.to_le_bytes());
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    let got: Result<usize, FatError> = vol.read_file("/A.BIN").map(|b| b.len());
    assert!(matches!(got, Err(FatError::Corrupt(_))), "{got:?}");
}

#[test]
fn lowercase_8_3_name_writes_case_bits_without_lfn() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/one.bin", b"data").unwrap();
    vol.unmount().unwrap();
    let slots = raw_slots(&disk.image(), 2);
    assert!(
        slots.iter().all(|s| s[11] != ATTR_LFN),
        "no LFN entry expected"
    );
    assert_eq!(&slots[1][..11], b"ONE     BIN");
    assert_eq!(slots[1][12], 0x18, "both NT lowercase bits");
    let tree = snapshot(&disk).unwrap();
    assert_eq!(tree.keys().collect::<Vec<_>>(), [&String::from("/one.bin")]);
    assert_clean(&disk, "case-bits");
}
