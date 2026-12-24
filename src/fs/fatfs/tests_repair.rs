//! Mounting after a power cut: the dirty marks and the repair of a cut rename.

use super::tests_disk::{
    assert_clean, cluster_offset, fsck, scratch_file, snapshot, Image, TestDisk, Tree, BLOCK,
};
use super::{FatError, FatVolume};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

type Step = fn(&mut FatVolume<'_>) -> Result<(), FatError>;

/// Offset of the boot sector state byte and its dirty bit.
const BOOT_STATE: usize = 65;
const BOOT_DIRTY: u8 = 0x01;
/// The "clean shutdown" bit of FAT entry 1.
const FAT_CLEAN: u32 = 0x0800_0000;
/// Seeds for the lost-write-cache variant of every cut.
const CACHE_SEEDS: u64 = 2;
const NEW_FILE: &str = "/written after repair";

/// A rename and the names that may hold the moved content.
struct Rename {
    name: &'static str,
    from: String,
    to: String,
    run: Step,
}

fn content(tag: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| tag.wrapping_add((i / 7) as u8)).collect()
}

fn long(c: char) -> String {
    format!("/{}", core::iter::repeat(c).take(230).collect::<String>())
}

fn setup(v: &mut FatVolume<'_>) -> Result<(), FatError> {
    v.create_dir("/d")?;
    v.create_dir("/e")?;
    v.write_file("/save.txt", &content(b'S', 2048))?;
    v.write_file(&long('a'), &content(b'L', 1300))?;
    v.write_file("/Case Only Long Name.txt", &content(b'C', 900))?;
    v.write_file("/e/target file.dat", &content(b'T', 700))?;
    v.create_dir("/d/moving dir")?;
    v.create_dir("/d/moving dir/nested")?;
    v.write_file("/d/moving dir/nested/inner", &content(b'I', 1100))?;
    v.write_file("/d/keep.bin", &content(b'K', 1500))
}

fn rename(name: &'static str, from: &str, to: &str, run: Step) -> Rename {
    let (from, to) = (String::from(from), String::from(to));
    Rename {
        name,
        from,
        to,
        run,
    }
}

fn renames() -> Vec<Rename> {
    let mut all = vec![
        rename("across dirs", "/save.txt", "/e/moved long name.txt", |v| {
            v.rename("/save.txt", "/e/moved long name.txt")
        }),
        rename("230 characters", &long('a'), &long('b'), |v| {
            v.rename(&long('a'), &long('b'))
        }),
        rename("230 characters, case only", &long('a'), &long('A'), |v| {
            v.rename(&long('a'), &long('A'))
        }),
        rename(
            "case only",
            "/Case Only Long Name.txt",
            "/case only long name.txt",
            |v| v.rename("/Case Only Long Name.txt", "/case only long name.txt"),
        ),
        rename("dir across dirs", "/d/moving dir", "/e/moved", |v| {
            v.rename("/d/moving dir", "/e/moved")
        }),
        rename("dir to root", "/d/moving dir", "/moved", |v| {
            v.rename("/d/moving dir", "/moved")
        }),
    ];
    let over = rename("over across dirs", "/e/target file.dat", "/save.txt", |v| {
        v.rename_replace("/e/target file.dat", "/save.txt")
    });
    all.push(over);
    all
}

/// The tree of a copy of `disk`, so that mounting it changes nothing.
fn tree_of(disk: &TestDisk, what: &str) -> Tree {
    snapshot(&TestDisk::new(disk.image())).unwrap_or_else(|e| panic!("{what}: {e}"))
}

fn under<'a>(tree: &'a Tree, root: &str) -> Vec<&'a String> {
    let below = format!("{root}/");
    tree.keys()
        .filter(|k| *k == root || k.starts_with(&below))
        .collect()
}

/// Remove `root` and everything below it.
fn delete(v: &mut FatVolume<'_>, tree: &Tree, root: &str) -> Result<(), FatError> {
    under(tree, root)
        .into_iter()
        .rev()
        .try_for_each(|p| v.remove(p))
}

/// The repaired tree is the old or the new one.
fn check_repaired(old: &Tree, new: &Tree, got: &Tree, what: &str) {
    let names: Vec<&String> = got.keys().collect();
    assert!(got == old || got == new, "{what}: after repair: {names:?}");
}

/// fsck.fat may only complain about clusters nothing refers to.
fn assert_only_lost(disk: &TestDisk, what: &str) {
    const ALLOWED: [&str; 5] = [
        "Reclaimed ",
        "Free cluster summary wrong",
        "  Auto-correcting.",
        "Leaving filesystem unchanged.",
        "IMG: ",
    ];
    let (_, report) = fsck(&disk.image(), "repair");
    let fine = report
        .lines()
        .all(|l| ALLOWED.iter().any(|p| l.starts_with(p)));
    assert!(fine, "{what}: fsck.fat after repair:\n{report}");
}

/// Mount the cut image, delete the moved name, write a file, compare all.
fn repair_then_use(case: &Rename, disk: &TestDisk, old: &Tree, new: &Tree, what: &str) {
    let mut vol = FatVolume::mount(disk, 0).unwrap_or_else(|e| panic!("{what}: {e:?}"));
    assert_eq!(vol.read_only_reason(), None, "{what}");
    vol.unmount().unwrap();
    assert_only_lost(disk, what);
    let mut want = tree_of(disk, what);
    check_repaired(old, new, &want, what);
    let moved = [&case.to, &case.from]
        .into_iter()
        .find(|p| want.contains_key(p.as_str()))
        .unwrap_or_else(|| panic!("{what}: both names lost"));
    let mut vol = FatVolume::mount(disk, 0).unwrap();
    delete(&mut vol, &want, moved).unwrap_or_else(|e| panic!("{what}: delete: {e:?}"));
    let written = content(b'Z', 6000);
    vol.write_file(NEW_FILE, &written).unwrap();
    vol.unmount().unwrap();
    for path in under(&want.clone(), moved)
        .into_iter()
        .cloned()
        .collect::<Vec<_>>()
    {
        want.remove(&path);
    }
    want.insert(String::from(NEW_FILE), Some(written));
    let got = tree_of(disk, what);
    let changed: Vec<&String> = want
        .keys()
        .filter(|k| got.get(*k) != want.get(*k))
        .collect();
    assert!(got == want, "{what}: files changed: {changed:?}");
}

fn base_image() -> Image {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    setup(&mut vol).unwrap();
    vol.unmount().unwrap();
    disk.image()
}

fn cut_disk(base: &Image, run: Step, cut: usize) -> TestDisk {
    let disk = TestDisk::new(base.clone());
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    run(&mut vol).unwrap();
    disk.cut_after.set(cut);
    assert!(vol.flush().is_err());
    disk.heal();
    disk
}

fn cut_rename(case: &Rename, base: &Image) {
    let disk = TestDisk::new(base.clone());
    let old = tree_of(&disk, case.name);
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    (case.run)(&mut vol).unwrap();
    vol.flush().unwrap();
    let new = tree_of(&disk, case.name);
    for cut in 0..=disk.writes.get() {
        for seed in 0..=CACHE_SEEDS {
            let disk = cut_disk(base, case.run, cut);
            if seed > 0 {
                disk.lose_unsynced(seed * 977 + cut as u64);
            }
            let what = format!("{} cut {cut} seed {seed}", case.name);
            repair_then_use(case, &disk, &old, &new, &what);
        }
    }
}

#[test]
fn a_cut_rename_is_repaired_at_mount_and_shares_nothing() {
    let base = base_image();
    let failed: Vec<&str> = renames()
        .iter()
        .filter(|c| std::panic::catch_unwind(|| cut_rename(c, &base)).is_err())
        .map(|c| c.name)
        .collect();
    assert!(failed.is_empty(), "failed renames: {failed:?}");
}

fn state_bits(disk: &TestDisk) -> (bool, bool) {
    let at = 32 * 512 + 4;
    let raw = disk.bytes(at..at + 4);
    let entry = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let boot = disk.bytes(BOOT_STATE..BOOT_STATE + 1)[0];
    (boot & BOOT_DIRTY != 0, entry & FAT_CLEAN == 0)
}

#[test]
fn the_volume_is_marked_dirty_from_the_first_write_to_unmount() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.unmount().unwrap();
    assert_eq!(disk.writes.get(), 0, "an unused mount writes nothing");
    vol.write_file("/a", b"a").unwrap();
    vol.flush().unwrap();
    assert_eq!(state_bits(&disk), (true, true));
    vol.unmount().unwrap();
    assert_eq!(state_bits(&disk), (false, false));
    assert_clean(&disk, "marks");
}

#[test]
fn the_dirty_marks_are_durable_before_anything_else_is_written() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/a", b"a").unwrap();
    disk.fail_barrier.set(0);
    assert_eq!(vol.flush(), Err(FatError::Io));
    // Boot sector and both FAT copies of entry 1.
    assert_eq!(disk.writes.get(), 3);
}

#[test]
fn a_dirty_volume_with_damage_is_mounted_read_only() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/one", &content(b'1', 600)).unwrap();
    vol.write_file("/two", &content(b'2', 600)).unwrap();
    vol.flush().unwrap();
    // Cross-link: make the second file start where the first one does, with
    // another size, which no cut rename produces.
    let root = cluster_offset(&disk.image(), 2);
    let at = |name: &[u8]| {
        (root..root + 512)
            .step_by(32)
            .find(|&i| disk.bytes(i..i + 3) == name)
            .unwrap()
    };
    let (one, two) = (at(b"ONE"), at(b"TWO"));
    disk.patch(two + 26, &disk.bytes(one + 26..one + 28));
    disk.patch(two + 28, &599u32.to_le_bytes());
    let before = disk.image();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    assert!(vol.read_only_reason().is_some());
    assert_eq!(vol.write_file("/x", b"x"), Err(FatError::ReadOnly));
    assert_eq!(vol.remove("/one"), Err(FatError::ReadOnly));
    assert_eq!(vol.read_file("/one"), Ok(content(b'1', 600)));
    vol.unmount().unwrap();
    assert!(disk.image() == before, "a read-only volume was written");
}

#[test]
fn a_wrong_dotdot_no_cut_explains_makes_the_volume_read_only() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.create_dir("/a").unwrap();
    vol.create_dir("/a/b").unwrap();
    let a = vol.dir_cluster_of("/a").unwrap();
    let b = vol.dir_cluster_of("/a/b").unwrap();
    vol.flush().unwrap();
    let at = cluster_offset(&disk.image(), a) + 32 + 26;
    disk.patch(at, &(b as u16).to_le_bytes());
    let vol = FatVolume::mount(&disk, 0).unwrap();
    assert!(vol.read_only_reason().is_some());
}

#[test]
fn a_cut_while_the_marks_change_leaves_the_fat_copies_equal_after_mount() {
    for cut in 0.. {
        let disk = TestDisk::formatted();
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        disk.cut_after.set(cut);
        let done = vol.write_file("/a", b"a").and_then(|()| vol.unmount());
        disk.heal();
        FatVolume::mount(&disk, 0).unwrap().unmount().unwrap();
        assert_only_lost(&disk, &format!("cut {cut}"));
        if done.is_ok() {
            break;
        }
    }
}

/// Offset of the creation-time tenths in a short entry, and the value that
/// marks the source of a rename.
const TENTHS: usize = 13;
const MOVING: u8 = 0xFF;

/// An atomic save: `tmp` replaces `target`. `tmp` is created first, in
/// another block or directory, so that a walk meets it before the target and
/// the rename cannot be a single write.
fn cut_save(tmp: &str, target: &str) {
    let (old, new) = (content(b'O', 2048), content(b'N', 3000));
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.create_dir("/docs").unwrap();
    vol.write_file(tmp, &new).unwrap();
    for i in 0..20 {
        vol.write_file(&format!("/F{i:02}"), b"f").unwrap();
    }
    vol.write_file(target, &old).unwrap();
    vol.unmount().unwrap();
    let base = disk.image();
    for cut in 0.. {
        let mut finished = false;
        for seed in 0..=CACHE_SEEDS {
            let disk = TestDisk::new(base.clone());
            let mut vol = FatVolume::mount(&disk, 0).unwrap();
            vol.rename_replace(tmp, target).unwrap();
            disk.cut_after.set(cut);
            finished = vol.flush().is_ok();
            disk.heal();
            if seed > 0 {
                disk.lose_unsynced(seed * 977 + cut as u64);
            }
            let what = format!("{tmp} cut {cut} seed {seed}");
            let mut vol = FatVolume::mount(&disk, 0).unwrap();
            assert_eq!(vol.read_only_reason(), None, "{what}");
            let got = vol.read_file(target);
            assert!(
                got == Ok(old.clone()) || got == Ok(new.clone()),
                "{what}: {target} is {:?}",
                got.map(|c| c.len())
            );
            vol.unmount().unwrap();
            assert_only_lost(&disk, &what);
            assert_no_mark(&disk, &what);
        }
        if finished {
            break;
        }
    }
}

/// No live short entry anywhere in the data region still carries the mark.
fn assert_no_mark(disk: &TestDisk, what: &str) {
    let image = disk.image();
    let data = cluster_offset(&image, 2);
    // An all-zero block holds no live entry.
    let marked = image
        .used_blocks()
        .into_iter()
        .map(|block| block as usize * BLOCK)
        .filter(|&at| at >= data)
        .any(|at| {
            image.bytes(at..at + BLOCK).chunks_exact(32).any(|slot| {
                slot[0] != 0 && slot[0] != 0xE5 && slot[11] & 0x0F != 0x0F && slot[TENTHS] == MOVING
            })
        });
    assert!(!marked, "{what}: a surviving entry is marked");
}

#[test]
fn an_atomic_save_never_loses_the_target_name() {
    let long = format!("/save.tmp {}", "x".repeat(200));
    for (tmp, target) in [
        ("/save.tmp", "/save.txt"),
        ("/save.tmp", "/docs/save.txt"),
        (long.as_str(), "/save.txt"),
    ] {
        cut_save(tmp, target);
    }
}

/// Byte offset of the root entry whose 8.3 name starts with `name`.
fn root_slot(disk: &TestDisk, name: &[u8]) -> usize {
    let root = cluster_offset(&disk.image(), 2);
    (root..root + 512)
        .step_by(32)
        .find(|&i| disk.bytes(i..i + name.len()) == name)
        .unwrap()
}

#[test]
fn a_marked_entry_is_valid_to_fsck_and_mtools() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/kept.txt", b"still readable").unwrap();
    vol.unmount().unwrap();
    disk.patch(root_slot(&disk, b"KEPT") + TENTHS, &[MOVING]);
    assert_clean(&disk, "marked");
    let path = scratch_file("marked", &disk.image());
    let out = std::process::Command::new("mtype")
        .args(["-i", path.to_str().unwrap(), "::kept.txt"])
        .env("MTOOLS_SKIP_CHECK", "1")
        .output()
        .expect("mtools");
    std::fs::remove_file(&path).unwrap();
    assert_eq!(out.stdout, b"still readable");
}

#[test]
fn two_unmarked_names_for_one_chain_are_not_guessed_at() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/one", &content(b'1', 600)).unwrap();
    vol.write_file("/two", &content(b'2', 600)).unwrap();
    vol.flush().unwrap();
    // As another system would leave them: identical but for the name.
    let (one, two) = (root_slot(&disk, b"ONE"), root_slot(&disk, b"TWO"));
    let rest = disk.bytes(one + 11..one + 32);
    disk.patch(two + 11, &rest);
    let before = disk.image();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    assert!(vol.read_only_reason().is_some());
    vol.unmount().unwrap();
    assert!(disk.image() == before);
}

const CLUSTER: usize = 512;

/// The bytes of both FAT copies.
fn fats(disk: &TestDisk) -> Vec<u8> {
    disk.bytes(32 * 512..cluster_offset(&disk.image(), 2))
}

fn free_of(disk: &TestDisk) -> u32 {
    let copy = TestDisk::new(disk.image());
    let mut vol = FatVolume::mount(&copy, 0).unwrap();
    vol.free_clusters().unwrap()
}

/// A four-cluster file of one cluster's size, as a camera preallocates, on a
/// volume that was not unmounted.
fn preallocated() -> TestDisk {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/CLIP.MOV", &content(b'P', 4 * CLUSTER))
        .unwrap();
    vol.unmount().unwrap();
    let size = (CLUSTER as u32).to_le_bytes();
    disk.patch(root_slot(&disk, b"CLIP") + 28, &size);
    disk.patch(BOOT_STATE, &[BOOT_DIRTY]);
    let fat_copy = (cluster_offset(&disk.image(), 2) - 32 * 512) / 2;
    for at in [32 * 512 + 4, 32 * 512 + fat_copy + 4] {
        disk.patch(at, &(0x0FFF_FFFF & !FAT_CLEAN).to_le_bytes());
    }
    disk
}

#[test]
fn repair_leaves_a_chain_longer_than_its_file_alone() {
    let disk = preallocated();
    let before = fats(&disk);
    let vol = FatVolume::mount(&disk, 0).unwrap();
    assert_eq!(vol.read_only_reason(), None);
    let report = vol.repair_report();
    assert_eq!((report.longer_than_needed, report.lost_clusters), (1, 0));
    assert!(fats(&disk) == before, "the mount changed the FAT");
}

#[test]
fn append_uses_and_truncate_and_delete_free_preallocated_clusters() {
    let disk = preallocated();
    let free = free_of(&disk);
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    let mut want = content(b'P', CLUSTER);
    let more = content(b'M', 2 * CLUSTER + 7);
    vol.append_file("/CLIP.MOV", &more).unwrap();
    want.extend_from_slice(&more);
    assert_eq!(vol.read_file("/CLIP.MOV").unwrap(), want);
    assert_eq!(vol.free_clusters().unwrap(), free, "append allocated");
    // Cut to the same size: the fourth cluster is still needed; cut shorter.
    vol.truncate_file("/CLIP.MOV", CLUSTER as u32).unwrap();
    vol.unmount().unwrap();
    assert_eq!(free_of(&disk), free + 3);
    assert_clean(&disk, "prealloc-truncate");

    for len in [CLUSTER as u32, 0] {
        let disk = preallocated();
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        vol.truncate_file("/CLIP.MOV", len).unwrap();
        vol.unmount().unwrap();
        let freed = 4 - len.div_ceil(CLUSTER as u32);
        assert_eq!(free_of(&disk), free + freed, "truncate to {len}");
        assert_clean(&disk, "prealloc-same-size");
    }

    let disk = preallocated();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.remove("/CLIP.MOV").unwrap();
    vol.unmount().unwrap();
    assert_eq!(free_of(&disk), free + 4);
    assert_clean(&disk, "prealloc-delete");
}

#[test]
fn a_name_that_cannot_be_shown_is_kept_and_reached_by_its_short_name() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/photo X long name.jpg", b"picture")
        .unwrap();
    vol.unmount().unwrap();
    let root = cluster_offset(&disk.image(), 2);
    let first = (root..root + 512)
        .step_by(32)
        .find(|&i| disk.bytes(i + 11..i + 12)[0] == 0x0F && disk.bytes(i..i + 1)[0] & 0x1F == 1)
        .unwrap();
    // An unpaired surrogate, which Windows allows in a name.
    disk.patch(first + 3, &0xD800u16.to_le_bytes());
    disk.patch(BOOT_STATE, &[BOOT_DIRTY]);
    let dir = disk.bytes(root..root + 512);
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    assert_eq!(vol.repair_report().orphan_slots, 0);
    assert!(disk.bytes(root..root + 512) == dir, "repair changed a name");
    let names: Vec<String> = vol
        .read_dir("/")
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
    let path = format!("/{}", names[0]);
    assert_eq!(vol.read_file(&path).unwrap(), b"picture");
    // Removing the file takes its long-name slots with it.
    vol.remove(&path).unwrap();
    vol.unmount().unwrap();
    let live = disk
        .bytes(root..root + 512)
        .chunks_exact(32)
        // The volume label stays.
        .filter(|s| s[0] != 0 && s[0] != 0xE5 && s[11] != 0x08)
        .count();
    assert_eq!(live, 0, "long-name slots left behind");
}

#[test]
fn writes_after_a_failed_unmount_are_marked_dirty_again() {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.write_file("/a", b"a").unwrap();
    vol.flush().unwrap();
    // The barrier that would make the clean mark durable.
    disk.fail_barrier.set(disk.barriers.get() + 1);
    assert!(vol.unmount().is_err());
    vol.write_file("/b", b"b").unwrap();
    vol.flush().unwrap();
    assert_eq!(state_bits(&disk), (true, true));
    vol.unmount().unwrap();
    assert_eq!(state_bits(&disk), (false, false));
}

#[test]
fn a_retry_after_a_failed_final_barrier_writes_the_free_count_again() {
    let run = |fail: Option<usize>| {
        let disk = TestDisk::formatted();
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        vol.write_file("/a", &content(b'a', 3 * CLUSTER)).unwrap();
        vol.flush().unwrap();
        let info = disk.bytes(512..1024);
        vol.remove("/a").unwrap();
        if let Some(index) = fail {
            disk.fail_barrier.set(index);
            assert!(vol.flush().is_err());
            // The write cache is lost: the free count never reached the card.
            disk.patch(512, &info);
        }
        vol.flush().unwrap();
        (disk.barriers.get(), disk.bytes(512..1024))
    };
    let (barriers, good) = run(None);
    let (_, retried) = run(Some(barriers - 1));
    assert!(retried == good, "the free count is stale");
}
