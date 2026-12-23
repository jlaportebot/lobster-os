//! Cross-checks against dosfstools and mtools.

use super::tests_disk::{assert_clean, scratch_file, TestDisk};
use super::FatVolume;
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
    let path = scratch_file("mkfs", &vec![0u8; 40 * 1024 * 1024]);
    let image = path.to_str().unwrap();
    run("/usr/sbin/mkfs.fat", &["-F", "32", "-s", "1", image]);
    let source = scratch_file("source", b"from mtools");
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
