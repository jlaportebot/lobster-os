//! Power-cut and I/O-error tests: every operation, at every write.

use super::tests_disk::{fsck, snapshot, TestDisk, Tree};
use super::{FatError, FatVolume};
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

type Step = fn(&mut FatVolume<'_>) -> Result<(), FatError>;

/// One operation under test.
struct Case {
    name: &'static str,
    setup: Step,
    run: Step,
    /// A cut may leave both the old and the new name (never neither).
    may_duplicate: bool,
    /// The entry set spans two blocks, so a cut may orphan long-name slots.
    may_orphan: bool,
}

/// Seeds for the lost-write-cache variant of every cut.
const CACHE_SEEDS: u64 = 4;
/// Files that fill the directory `/full` to its last slot.
const FULL_DIR_FILES: usize = 14;

fn content(tag: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| tag.wrapping_add((i / 7) as u8)).collect()
}

fn base_tree(v: &mut FatVolume<'_>) -> Result<(), FatError> {
    v.create_dir("/d")?;
    v.create_dir("/e")?;
    v.create_dir("/empty")?;
    v.write_file("/d/keep.bin", &content(b'K', 1500))?;
    v.write_file("/save.txt", &content(b'O', 2048))?;
    v.write_file("/e/target file.dat", &content(b'T', 700))?;
    v.create_dir("/d/moving dir")?;
    v.write_file("/d/moving dir/inner", &content(b'I', 100))?;
    v.create_dir("/full")?;
    for i in 0..FULL_DIR_FILES {
        v.write_file(&format!("/full/F{i:02}"), b"f")?;
    }
    Ok(())
}

/// An operation run on `base_tree`.
fn case(name: &'static str, run: Step, may_duplicate: bool) -> Case {
    Case {
        name,
        setup: base_tree,
        run,
        may_duplicate,
        may_orphan: false,
    }
}

/// An operation on a name too long for its slots to share a block.
fn spanning(name: &'static str, setup: Step, run: Step) -> Case {
    Case {
        name,
        setup,
        run,
        may_duplicate: false,
        may_orphan: true,
    }
}

/// Create, overwrite, delete, rename, directories.
fn basic_cases() -> Vec<Case> {
    vec![
        case(
            "create",
            |v| v.write_file("/new file.txt", &content(b'N', 1800)),
            false,
        ),
        case(
            "overwrite",
            |v| v.write_file("/save.txt", &content(b'N', 3000)),
            false,
        ),
        case("delete", |v| v.remove("/save.txt"), false),
        case("rename", |v| v.rename("/save.txt", "/kept.txt"), false),
        case(
            "rename across dirs",
            |v| v.rename("/save.txt", "/e/moved long name.txt"),
            true,
        ),
        case(
            "rename dir across dirs",
            |v| v.rename("/d/moving dir", "/e/moved"),
            true,
        ),
        case("mkdir", |v| v.create_dir("/d/sub directory"), false),
        case("rmdir", |v| v.remove("/empty"), false),
        case(
            "directory growth",
            |v| v.write_file("/full/grown file.bin", &content(b'G', 900)),
            false,
        ),
        case(
            "directory growth by mkdir",
            |v| v.create_dir("/full/grown dir"),
            false,
        ),
    ]
}

/// Append, truncate and the other kinds of rename.
fn rewrite_cases() -> Vec<Case> {
    vec![
        case(
            "append",
            |v| v.append_file("/save.txt", &content(b'A', 1000)),
            false,
        ),
        case("truncate", |v| v.truncate_file("/save.txt", 100), false),
        case(
            "truncate to zero",
            |v| v.truncate_file("/save.txt", 0),
            false,
        ),
        case("extend", |v| v.truncate_file("/save.txt", 3000), false),
        case(
            "append within the last cluster",
            |v| v.append_file("/d/keep.bin", &content(b'A', 30)),
            false,
        ),
        case(
            "append past the last cluster",
            |v| v.append_file("/d/keep.bin", &content(b'A', 900)),
            false,
        ),
        case(
            "case-only rename",
            |v| v.rename("/save.txt", "/SAVE.txt"),
            false,
        ),
        case(
            "rename over",
            |v| v.rename_replace("/d/keep.bin", "/d/moving dir/inner"),
            true,
        ),
        case(
            "rename over same dir",
            |v| v.rename_replace("/full/F01", "/full/F02"),
            false,
        ),
        case(
            "rename over across dirs",
            |v| v.rename_replace("/e/target file.dat", "/save.txt"),
            true,
        ),
        case(
            "rename needing a new block",
            |v| v.rename("/full/F00", "/full/a longer name"),
            true,
        ),
    ]
}

fn cases() -> Vec<Case> {
    let mut all = basic_cases();
    all.extend(rewrite_cases());
    let create: Step = |v| v.write_file(&long_path(), b"x");
    let delete: Step = |v| v.remove(&long_path());
    all.push(spanning("create 255-char name", base_tree, create));
    all.push(spanning("delete 255-char name", long_tree, delete));
    all
}

fn long_path() -> alloc::string::String {
    format!("/{}", "n".repeat(255))
}

fn long_tree(v: &mut FatVolume<'_>) -> Result<(), FatError> {
    base_tree(v)?;
    v.write_file(&long_path(), b"x")
}

/// The image after `setup`, flushed.
fn base_image(case: &Case) -> Vec<u8> {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    (case.setup)(&mut vol).unwrap();
    vol.unmount().unwrap();
    disk.image()
}

/// The tree and image after the operation with no fault, and its write count.
fn reference(case: &Case, base: &[u8]) -> (Tree, Vec<u8>, usize, usize) {
    let disk = TestDisk::new(base.to_vec());
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    (case.run)(&mut vol).unwrap();
    vol.flush().unwrap();
    let tree = snapshot(&disk).unwrap();
    (tree, disk.image(), disk.writes.get(), disk.barriers.get())
}

/// fsck.fat lines a power cut is allowed to leave behind.
fn line_allowed(line: &str, may_duplicate: bool) -> bool {
    const ALWAYS: [&str; 13] = [
        "Dirty bit is set.",
        " Automatically removing dirty bit.",
        "There are differences between boot sector",
        "This is mostly harmless.",
        "Reclaimed ",
        "Free cluster summary wrong",
        "  Auto-correcting.",
        "Leaving filesystem unchanged.",
        "IMG: ",
        "FATs differ but appear to be intact.",
        "  Using first FAT.",
        "  65:01/00",
        "  Not automatically fixing this.",
    ];
    const DUPLICATE: [&str; 7] = [
        " share clusters.",
        "  Truncating second",
        "  Truncating first",
        "  Truncating file to",
        " File size is ",
        "  File size is ",
        "Invalid '..' entry",
    ];
    ALWAYS.iter().any(|p| line.starts_with(p))
        || (may_duplicate && DUPLICATE.iter().any(|p| line.contains(p)))
}

/// What fsck.fat prints for long-name slots whose short entry is missing.
const ORPHAN: [&str; 4] = [
    "rphaned long file name",
    "Auto-deleting.",
    "Not auto-correcting",
    "ong filename",
];

/// The kinds of complaint counted in the report.
const KINDS: [(&str, &str); 6] = [
    ("Reclaimed ", "lost clusters"),
    ("Free cluster summary wrong", "stale free count"),
    ("FATs differ", "FAT copies differ"),
    ("share clusters", "two names, one chain"),
    ("Invalid '..' entry", "stale '..'"),
    ("ong file name", "orphan long-name slots"),
];

type Seen = BTreeSet<&'static str>;

fn check_fsck(image: &[u8], case: &Case, what: &str, seen: &mut Seen) {
    let (_, report) = fsck(image, "cut");
    let shared = case.may_duplicate && report.contains("share clusters.");
    let orphan = |l: &str| case.may_orphan && ORPHAN.iter().any(|p| l.contains(p));
    // A cut append or truncate leaves the size with a longer chain.
    let longer = ["append", "truncate", "extend"]
        .iter()
        .any(|p| case.name.starts_with(p));
    let overlong = |l: &str| {
        longer
            && (l.starts_with('/')
                || l.contains("ile size is ")
                || l.contains("Truncating file to"))
    };
    let bad: Vec<&str> = report
        .lines()
        .filter(|l| !line_allowed(l, shared) && !orphan(l) && !overlong(l))
        // The two paths of a shared chain are printed on their own lines.
        .filter(|l| !(shared && l.starts_with('/')))
        .collect();
    assert!(
        bad.is_empty(),
        "{} {what}: fsck.fat says\n{report}",
        case.name
    );
    let kinds = KINDS.iter().filter(|(text, _)| report.contains(text));
    seen.extend(kinds.map(|(_, kind)| *kind));
}

/// Old, new, or (where allowed) both names.
fn check_state(case: &Case, old: &Tree, new: &Tree, disk: &TestDisk, what: &str) {
    let got = snapshot(disk).unwrap_or_else(|e| panic!("{} {what}: {e}", case.name));
    // The mount repairs a cut rename. A cut rename-over may then keep only
    // the source name: the two names cannot be told apart on disk.
    let unnamed = case.may_duplicate
        && new.iter().any(|(path, content)| {
            let mut without = old.clone();
            without.remove(path).is_some_and(|was| was != *content) && got == without
        });
    let fine = got == *old || got == *new || unnamed;
    let names: Vec<&String> = got.keys().collect();
    assert!(fine, "{} {what}: neither old nor new: {names:?}", case.name);
}

/// Run the operation with power lost after `cut` writes.
fn cut_run(case: &Case, base: &[u8], cut: usize) -> TestDisk {
    let disk = TestDisk::new(base.to_vec());
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    (case.run)(&mut vol).unwrap();
    disk.cut_after.set(cut);
    let flushed = vol.flush();
    assert!(flushed.is_err(), "{} cut {cut}: flush succeeded", case.name);
    disk.heal();
    disk
}

fn cut_every_write(case: &Case) -> usize {
    let base = base_image(case);
    let old = snapshot(&TestDisk::new(base.clone())).unwrap();
    let (new, _, writes, _) = reference(case, &base);
    let mut seen = Seen::new();
    for cut in 0..writes {
        let disk = cut_run(case, &base, cut);
        check_state(case, &old, &new, &disk, &format!("cut after {cut}"));
        check_fsck(&disk.image(), case, &format!("cut after {cut}"), &mut seen);
        for seed in 0..CACHE_SEEDS {
            let disk = cut_run(case, &base, cut);
            disk.lose_unsynced(seed * 1000 + cut as u64);
            let what = format!("cut after {cut}, cache lost, seed {seed}");
            check_state(case, &old, &new, &disk, &what);
            check_fsck(&disk.image(), case, &what, &mut seen);
        }
    }
    println!("FSCK | {} | {seen:?}", case.name);
    writes
}

/// One write (or barrier) fails, the retry must give the fault-free result.
fn fail_then_retry(case: &Case) {
    let base = base_image(case);
    let (_, image, writes, barriers) = reference(case, &base);
    let faults = (0..writes)
        .map(|i| (true, i))
        .chain((0..barriers).map(|i| (false, i)));
    for (is_write, index) in faults {
        let disk = TestDisk::new(base.clone());
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        (case.run)(&mut vol).unwrap();
        let fault = if is_write {
            &disk.fail_write
        } else {
            &disk.fail_barrier
        };
        fault.set(index);
        let what = format!(
            "{} {} {index}",
            case.name,
            if is_write { "write" } else { "barrier" }
        );
        assert_eq!(vol.flush(), Err(FatError::Io), "{what}");
        disk.heal();
        assert_eq!(vol.flush(), Ok(()), "{what} retry");
        assert!(
            disk.image() == image,
            "{what}: retry differs from fault-free run"
        );
    }
}

#[test]
fn every_operation_survives_a_cut_at_every_write() {
    let mut failures = Vec::new();
    println!("CUT-TABLE | operation | cut points | runs |");
    for case in cases() {
        match std::panic::catch_unwind(|| cut_every_write(&case)) {
            Ok(cuts) => println!(
                "CUT-TABLE | {} | {cuts} | {} |",
                case.name,
                cuts * (1 + CACHE_SEEDS as usize)
            ),
            Err(_) => failures.push(case.name),
        }
    }
    assert!(failures.is_empty(), "failed operations: {failures:?}");
}

#[test]
fn every_operation_survives_one_failed_write_and_a_retry() {
    let mut failures = Vec::new();
    for case in cases() {
        if std::panic::catch_unwind(|| fail_then_retry(&case)).is_err() {
            failures.push(case.name);
        }
    }
    assert!(failures.is_empty(), "failed operations: {failures:?}");
}

/// Operations batched into one flush.
const BATCH: [Step; 8] = [
    |v| v.remove("/save.txt"),
    |v| v.write_file("/save.txt", &content(b'2', 900)),
    |v| v.create_dir("/x"),
    |v| v.write_file("/x/y", &content(b'Y', 600)),
    |v| v.rename("/d/keep.bin", "/x/keep"),
    |v| v.write_file("/full/grown file.bin", &content(b'G', 900)),
    |v| v.rename("/full/grown file.bin", "/x/grown"),
    |v| v.remove("/full/F03"),
];

/// The tree after each prefix of the batch.
fn batch_states(base: &[u8]) -> Vec<Tree> {
    let disk = TestDisk::new(base.to_vec());
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    let mut states = vec![snapshot(&disk).unwrap()];
    for step in BATCH {
        step(&mut vol).unwrap();
        vol.flush().unwrap();
        states.push(snapshot(&disk).unwrap());
    }
    states
}

/// Every path holds something it held between two operations, and a file that
/// is only moved is never missing from both places.
fn check_batch(states: &[Tree], disk: &TestDisk, what: &str) {
    let got = snapshot(disk).unwrap_or_else(|e| panic!("batch {what}: {e}"));
    let paths = states.iter().flat_map(|s| s.keys()).chain(got.keys());
    for path in paths {
        let now = got.get(path);
        assert!(
            states.iter().any(|s| s.get(path) == now),
            "batch {what}: {path}"
        );
    }
    let keep = Some(content(b'K', 1500));
    assert!(
        got.values().any(|v| *v == keep),
        "batch {what}: moved file lost"
    );
}

#[test]
fn batched_operations_survive_a_cut_at_every_write() {
    let case = Case {
        name: "batch",
        setup: base_tree,
        run: |v| BATCH.iter().try_for_each(|step| step(v)),
        may_duplicate: true,
        may_orphan: false,
    };
    let base = base_image(&case);
    let states = batch_states(&base);
    let (_, _, writes, _) = reference(&case, &base);
    let mut seen = Seen::new();
    for cut in 0..writes {
        for seed in 0..=CACHE_SEEDS {
            let disk = cut_run(&case, &base, cut);
            if seed > 0 {
                disk.lose_unsynced(seed * 1000 + cut as u64);
            }
            let what = format!("cut after {cut}, seed {seed}");
            check_batch(&states, &disk, &what);
            check_fsck(&disk.image(), &case, &what, &mut seen);
        }
    }
    println!(
        "CUT-TABLE | batch of {} operations | {writes} |",
        BATCH.len()
    );
    println!("FSCK | batch | {seen:?}");
    fail_then_retry(&case);
}

#[test]
fn a_failed_read_stages_nothing() {
    let case = &cases()[0];
    let base = base_image(case);
    for run in cases().iter().filter(|c| c.name != "delete 255-char name") {
        let disk = TestDisk::new(base.clone());
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        disk.fail_reads.set(true);
        assert_eq!((run.run)(&mut vol), Err(FatError::Io), "{}", run.name);
        disk.heal();
        vol.flush().unwrap();
        assert!(
            disk.image() == base,
            "{}: a failed operation wrote",
            run.name
        );
        (run.run)(&mut vol).unwrap_or_else(|e| panic!("{} after the error: {e:?}", run.name));
    }
}

/// The append must not overwrite bytes the file on disk still shows.
#[test]
fn an_append_after_an_unflushed_truncate_survives_a_cut() {
    let base = base_image(&cases()[0]);
    let old = content(b'O', 2048);
    let short = old[..100].to_vec();
    let mut new = short.clone();
    new.extend(content(b'A', 900));
    for cut in 0.. {
        let disk = TestDisk::new(base.clone());
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        vol.truncate_file("/save.txt", 100).unwrap();
        disk.cut_after.set(cut);
        let done = vol
            .append_file("/save.txt", &content(b'A', 900))
            .and_then(|()| vol.flush());
        disk.heal();
        let tree = snapshot(&disk).unwrap();
        let got = tree["/save.txt"].clone().unwrap();
        assert!(
            got == old || got == short || got == new,
            "cut {cut}: {} bytes",
            got.len()
        );
        if done.is_ok() {
            assert!(got == new);
            break;
        }
    }
}

/// The first staged image of the new file's entry still has its long size when
/// the truncate ends the chain early.
#[test]
fn a_truncate_after_unflushed_changes_survives_a_cut() {
    let base = base_image(&cases()[0]);
    for cut in 0.. {
        let disk = TestDisk::new(base.clone());
        let mut vol = FatVolume::mount(&disk, 0).unwrap();
        disk.cut_after.set(cut);
        let done = vol
            .write_file("/d/new", &content(b'N', 3000))
            .and_then(|()| vol.write_file("/e/other", b"x"))
            .and_then(|()| vol.truncate_file("/d/new", 100))
            .and_then(|()| vol.flush());
        disk.heal();
        let after = FatVolume::mount(&disk, 0).unwrap();
        assert_eq!(after.read_only_reason(), None, "cut {cut}");
        if done.is_ok() {
            break;
        }
    }
}
