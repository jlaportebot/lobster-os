//! Mounting after a power cut: the dirty marks and the repair of a cut rename.

use super::tests_disk::{assert_clean, cluster_offset, fsck, snapshot, TestDisk, Tree};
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
    /// Set when the rename replaces a file (see `check_repaired`).
    over: bool,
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
        over: false,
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
    let mut over = rename("over across dirs", "/e/target file.dat", "/save.txt", |v| {
        v.rename_replace("/e/target file.dat", "/save.txt")
    });
    over.over = true;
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

/// The repaired tree is the old or the new one. A cut rename-over may instead
/// keep only the source name: the two names cannot be told apart on disk.
fn check_repaired(case: &Rename, old: &Tree, new: &Tree, got: &Tree, what: &str) {
    let mut unnamed = old.clone();
    unnamed.remove(&case.to);
    let fine = got == old || got == new || (case.over && *got == unnamed);
    let names: Vec<&String> = got.keys().collect();
    assert!(fine, "{what}: after repair: {names:?}");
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
    check_repaired(case, old, new, &want, what);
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

fn base_image() -> Vec<u8> {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    setup(&mut vol).unwrap();
    vol.unmount().unwrap();
    disk.image()
}

fn cut_disk(base: &[u8], run: Step, cut: usize) -> TestDisk {
    let disk = TestDisk::new(base.to_vec());
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    run(&mut vol).unwrap();
    disk.cut_after.set(cut);
    assert!(vol.flush().is_err());
    disk.heal();
    disk
}

fn cut_rename(case: &Rename, base: &[u8]) {
    let disk = TestDisk::new(base.to_vec());
    let old = tree_of(&disk, case.name);
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    (case.run)(&mut vol).unwrap();
    vol.flush().unwrap();
    let new = tree_of(&disk, case.name);
    for cut in 0..disk.writes.get() {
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
    let image = disk.image();
    let at = 32 * 512 + 4;
    let entry = u32::from_le_bytes([image[at], image[at + 1], image[at + 2], image[at + 3]]);
    (image[BOOT_STATE] & BOOT_DIRTY != 0, entry & FAT_CLEAN == 0)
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
    let image = disk.image();
    let at = |name: &[u8]| {
        (root..root + 512)
            .step_by(32)
            .find(|&i| image[i..i + 3] == *name)
            .unwrap()
    };
    let (one, two) = (at(b"ONE"), at(b"TWO"));
    disk.patch(two + 26, &image[one + 26..one + 28]);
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
