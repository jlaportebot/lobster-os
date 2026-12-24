//! Cross-checks against dosfstools and mtools.

use super::tests_disk::{assert_clean, fsck, scratch_file, Image, TestDisk};
use super::{FatError, FatVolume};
use alloc::vec;
use alloc::vec::Vec;
use std::process::Command;

const NAMES: [&str; 7] = [
    "lower.bin",
    "UPPER.BIN",
    "Mixed Case Name.txt",
    "with space",
    ".hidden",
    "dir/inner file.dat",
    "n123",
];

fn run(tool: &str, args: &[&str]) -> Vec<u8> {
    let out = Command::new(tool)
        .args(args)
        .env("MTOOLS_SKIP_CHECK", "1")
        .env("LC_ALL", "C.UTF-8")
        .output()
        .expect("mtools and dosfstools must be installed for the FAT tests");
    assert!(out.status.success(), "{tool} {args:?}: {out:?}");
    out.stdout
}

#[test]
fn mtools_reads_what_the_driver_wrote() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.create_dir("/dir").unwrap();
    for name in NAMES {
        vol.write_file(&format!("/{name}"), name.as_bytes())
            .unwrap();
    }
    vol.rename("/with space", "/dir/moved File").unwrap();
    vol.append_file("/lower.bin", &[b'+'; 2000]).unwrap();
    vol.unmount().unwrap();
    assert_clean(&disk, "interop-write");
    let path = scratch_file("interop", &disk.image());
    let image = path.to_str().unwrap();
    let mut expected = NAMES.map(|n| (n, n.as_bytes().to_vec()));
    expected[0].1.extend_from_slice(&[b'+'; 2000]);
    expected[3].0 = "dir/moved File";
    for (name, content) in expected {
        let got = run("mtype", &["-i", image, &format!("::{name}")]);
        assert_eq!(got, content, "{name}");
    }
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn driver_reads_what_mkfs_and_mtools_wrote() {
    let path = scratch_file("mkfs", &Image::from(vec![0u8; 40 * 1024 * 1024]));
    let image = path.to_str().unwrap();
    run("/usr/sbin/mkfs.fat", &["-F", "32", "-s", "1", image]);
    let source = scratch_file("source", &Image::from(b"from mtools".to_vec()));
    run("mmd", &["-i", image, "::Some Directory"]);
    for name in ["::plain.txt", "::Some Directory/A Long File Name.data"] {
        run("mcopy", &["-i", image, source.to_str().unwrap(), name]);
    }
    let disk = TestDisk::new(std::fs::read(&path).unwrap());
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    for name in ["/plain.txt", "/Some Directory/A Long File Name.data"] {
        assert_eq!(vol.read_file(name), Ok(b"from mtools".to_vec()), "{name}");
    }
    vol.remove("/Some Directory/A Long File Name.data").unwrap();
    vol.remove("/Some Directory").unwrap();
    vol.write_file("/new file", b"x").unwrap();
    vol.unmount().unwrap();
    assert_clean(&disk, "interop-mkfs");
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(&source).unwrap();
}

/// Operations of every kind, a flush after each few.
fn mixed_load(vol: &mut FatVolume<'_>) -> Result<(), FatError> {
    for round in 0..6u8 {
        let dir = format!("/Photos {round}");
        vol.create_dir(&dir)?;
        for i in 0..5 {
            let name = format!("{dir}/holiday picture number {i}.jpg");
            vol.write_file(&name, &vec![round + i; 700 * usize::from(i) + 1])?;
        }
        vol.append_file(&format!("{dir}/holiday picture number 1.jpg"), &[9; 5000])?;
        vol.truncate_file(&format!("{dir}/holiday picture number 4.jpg"), 100)?;
        vol.rename(
            &format!("{dir}/holiday picture number 0.jpg"),
            &format!("/kept {round}"),
        )?;
        vol.rename_replace(
            &format!("{dir}/holiday picture number 2.jpg"),
            &format!("{dir}/holiday picture number 3.jpg"),
        )?;
        vol.remove(&format!("{dir}/holiday picture number 1.jpg"))?;
        vol.rename(&dir, &format!("/Sorted {round}"))?;
        vol.flush()?;
    }
    Ok(())
}

/// Cut the mixed load at every `CUT_STRIDE`th write.
const CUT_STRIDE: usize = 1;

fn mkfs_image() -> Image {
    let path = scratch_file("load", &Image::from(vec![0u8; 40 * 1024 * 1024]));
    run(
        "/usr/sbin/mkfs.vfat",
        &["-F", "32", "-s", "1", path.to_str().unwrap()],
    );
    let image = Image::from(std::fs::read(&path).unwrap());
    std::fs::remove_file(&path).unwrap();
    image
}

#[test]
fn a_mixed_load_on_a_mkfs_volume_is_clean_also_after_cuts() {
    let base = mkfs_image();
    let disk = TestDisk::new(base.clone());
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    mixed_load(&mut vol).unwrap();
    vol.unmount().unwrap();
    assert_clean(&disk, "mixed-load");
    let writes = disk.writes.get();
    let (mut cuts, mut unclean) = (0, 0);
    for cut in (0..writes).step_by(CUT_STRIDE) {
        let disk = TestDisk::new(base.clone());
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        disk.cut_after.set(cut);
        let done = mixed_load(&mut vol).and_then(|()| vol.unmount());
        assert!(done.is_err(), "cut {cut} was not reached");
        disk.heal();
        disk.lose_unsynced(cut as u64);
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        assert_eq!(vol.read_only_reason(), None, "cut {cut}");
        vol.unmount().unwrap();
        let (code, report) = fsck(&disk.image(), "mixed-cut");
        let allowed = [
            "Reclaimed ",
            "Free cluster summary wrong",
            "  Auto-correcting.",
            "Leaving filesystem unchanged.",
            "IMG: ",
        ];
        // A cut append or truncate leaves a chain longer than the size, which
        // is valid. fsck.fat names the file and offers to shorten it.
        let longer = |l: &str| {
            l.starts_with('/')
                || l.contains("cluster chain length is >")
                || l.starts_with("  Truncating file to ")
        };
        let fine = report
            .lines()
            .all(|l| longer(l) || allowed.iter().any(|p| l.starts_with(p)));
        assert!(fine, "cut {cut}: fsck.fat after repair:\n{report}");
        cuts += 1;
        unclean += usize::from(code != 0);
    }
    println!("MIXED | {writes} writes | {cuts} cuts repaired | {unclean} with lost clusters only");
}
