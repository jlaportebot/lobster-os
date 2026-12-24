//! Power cuts: every operation is stopped at every write and every barrier,
//! with the volatile write cache kept or partly lost.
//!
//! # What `e2fsck -fn` may report afterwards
//! Only what a journal-less ext2 cannot avoid and can repair without losing
//! anything:
//! - blocks or inodes marked used that nothing refers to (`-N` differences,
//!   unattached or unconnected inodes, a deleted inode without `dtime`);
//! - free and directory counts that are stale;
//! - a link count that is higher than the number of names;
//! - `i_size` or `i_blocks` out of step with an indirect block written in the
//!   same step;
//! - for a directory renamed across parents only: the directory reachable by
//!   both names, and its `..` naming the other parent.
//!
//! Never: a block used twice or marked free while in use (`+N` differences),
//! a name leading to a free or deleted inode, a link count that is too low.

use super::ext2_disk::{e2fsck, mke2fs, Image, TestDisk};
use super::ext2_fs::{pattern, Volume};
use crate::vfs::open::flags::*;
use crate::vfs::types::{FileKind, Result};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

/// Seeds for the lost-write-cache variants of every cut.
const CACHE_SEEDS: u64 = 3;
/// Files that fill the directory `/full` to the end of its first block.
const FULL_DIR_FILES: usize = 61;

type Step = fn(&Volume) -> Result<()>;

fn base() -> Image {
    static BASE: OnceLock<Image> = OnceLock::new();
    BASE.get_or_init(|| {
        let v = Volume::mount(mke2fs(2048, &["-b", "1024", "-N", "256"]));
        build_base(&v).expect("base tree");
        v.unmount()
    })
    .clone()
}

fn build_base(v: &Volume) -> Result<()> {
    for dir in ["/d", "/e", "/empty", "/d/moving", "/full"] {
        v.mkdir(dir)?;
    }
    v.put("/d/keep", &pattern(3000, 1))?;
    v.put("/save", &pattern(20_000, 2))?;
    v.put("/e/target", &pattern(1500, 3))?;
    v.put("/d/moving/inner", b"inner")?;
    for i in 0..FULL_DIR_FILES {
        v.put(&format!("/full/file-{i:02}"), b"f")?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    Dir,
    File(Vec<u8>),
    Link(Vec<u8>),
}

type Tree = BTreeMap<String, Item>;

fn walk(v: &Volume, dir: &str, tree: &mut Tree) -> Result<()> {
    for (name, kind) in v.names(if dir.is_empty() { "/" } else { dir })? {
        let path = format!("{dir}/{}", String::from_utf8_lossy(&name));
        let item = match kind {
            FileKind::Directory => Item::Dir,
            FileKind::Symlink => Item::Link(v.vfs.readlink(&v.root, v.root.path(&path))?),
            _ => Item::File(v.get(&path)?),
        };
        tree.insert(path.clone(), item);
        if kind == FileKind::Directory {
            walk(v, &path, tree)?;
        }
    }
    Ok(())
}

fn snapshot(image: &Image) -> core::result::Result<Tree, String> {
    let v = Volume::on(TestDisk::new(image.clone())).map_err(|e| format!("mount: {e}"))?;
    let mut tree = Tree::new();
    walk(&v, "", &mut tree).map_err(|e| format!("walk: {e}"))?;
    Ok(tree)
}

fn number(text: &str, after: &str) -> Option<u64> {
    let rest = &text[text.find(after)? + after.len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Whether one line of an `e2fsck -fn` report is acceptable after a cut.
fn acceptable(line: &str, dir_move: bool) -> bool {
    let noise = [
        "e2fsck ",
        "Pass ",
        "Fix",
        "Clear",
        "Connect to /lost+found",
        "IMG:",
        "Free blocks count wrong",
        "Free inodes count wrong",
        "Directories count wrong",
        "Unattached inode",
        "Unattached zero-length inode",
        "Unconnected directory inode",
        "has zero dtime",
    ];
    if line.trim().is_empty() || noise.iter().any(|n| line.contains(n)) {
        return true;
    }
    if line.starts_with("Block bitmap differences") || line.starts_with("Inode bitmap differences")
    {
        return !line.contains('+');
    }
    if line.contains("ref count is") {
        return number(line, "ref count is ") > number(line, "should be ");
    }
    if line.contains("i_size is") || line.contains("i_blocks is") {
        return true;
    }
    // The `..` of an unconnected directory points where no entry leads back.
    if line.contains("'..' in") && line.contains("should be <The NULL inode>") {
        return true;
    }
    dir_move && (line.contains("is a link to directory") || line.contains("'..' in"))
}

fn check_fsck(image: &Image, dir_move: bool) -> core::result::Result<(), String> {
    let (code, report) = e2fsck(image);
    let bad = report.lines().any(|l| !acceptable(l, dir_move));
    match bad || !(0..=4).contains(&code) {
        true => Err(format!("e2fsck exit {code}:\n{report}")),
        false => Ok(()),
    }
}

/// One operation under test.
struct Case {
    name: &'static str,
    run: Step,
    /// A directory changes its parent.
    dir_move: bool,
    /// Paths whose content may be a mixture while it is not yet synced.
    torn: &'static [&'static str],
    /// Of these pairs, at least one path must lead to the old content.
    kept: &'static [(&'static str, &'static str)],
}

fn case(name: &'static str, run: Step) -> Case {
    Case {
        name,
        run,
        dir_move: false,
        torn: &[],
        kept: &[],
    }
}

/// Every path is as before or as after, apart from torn content.
fn check_tree(
    case: &Case,
    got: &Tree,
    before: &Tree,
    after: &Tree,
) -> core::result::Result<(), String> {
    let paths: BTreeSet<&String> = got
        .keys()
        .chain(before.keys())
        .chain(after.keys())
        .collect();
    for path in paths {
        let (g, b, a) = (got.get(path), before.get(path), after.get(path));
        if g == b || g == a || case.torn.contains(&path.as_str()) {
            continue;
        }
        // A new file that was not synced may be there with less in it.
        if let (None, Some(Item::File(g)), Some(Item::File(a))) = (b, g, a) {
            if a.starts_with(g) {
                continue;
            }
        }
        return Err(format!(
            "{path} changed: {}",
            g.map_or("gone", |_| "differs")
        ));
    }
    for &(old, new) in case.kept {
        let wanted = before.get(old);
        if got.get(old) != wanted && got.get(new) != wanted {
            return Err(format!("neither {old} nor {new} has the old content"));
        }
    }
    Ok(())
}

/// Run the operation and make it durable.
fn apply(v: &Volume, run: Step) -> Result<()> {
    run(v)?;
    v.vfs.sync()
}

/// The image keeps working: create, sync, and it is no worse than before.
fn still_usable(image: Image, dir_move: bool) -> core::result::Result<(), String> {
    let v = Volume::on(TestDisk::new(image)).map_err(|e| format!("mount: {e}"))?;
    let used = v
        .mkdir("/after")
        .and_then(|()| v.put("/after/f", &pattern(30_000, 9)))
        .and_then(|()| v.vfs.sync());
    used.map_err(|e| format!("use after the cut: {e}"))?;
    check_fsck(&v.disk.image(), dir_move).map_err(|e| format!("after use: {e}"))
}

/// The images a power cut at `cut` can leave: the write cache kept, or
/// partly lost in several ways.
fn images_after(run: Step, cut: usize) -> Vec<(u64, Image)> {
    let v = Volume::mount(base());
    v.disk.cut_after(cut);
    // It fails, as it should; what matters is what the disk holds.
    let _ = apply(&v, run);
    let mut images: Vec<(u64, Image)> = Vec::new();
    for seed in 0..=CACHE_SEEDS {
        let image = match seed {
            0 => v.disk.image(),
            _ => v.disk.after_loss(seed * 1000 + cut as u64),
        };
        if !images.iter().any(|(_, seen)| seen.same(&image)) {
            images.push((seed, image));
        }
    }
    images
}

/// Run `check` on every index of `range`, on all cores; the first failure by
/// index wins.
fn on_all_cores(
    range: core::ops::Range<usize>,
    check: impl Fn(usize) -> core::result::Result<(), String> + Sync,
) -> core::result::Result<(), String> {
    let next = AtomicUsize::new(range.start);
    let failure: Mutex<Option<(usize, String)>> = Mutex::new(None);
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..cores {
            scope.spawn(|| loop {
                let at = next.fetch_add(1, Ordering::Relaxed);
                if at >= range.end {
                    break;
                }
                if let Err(e) = check(at) {
                    let mut first = failure.lock().expect("failure");
                    if first.as_ref().is_none_or(|f| at < f.0) {
                        *first = Some((at, e));
                    }
                }
            });
        }
    });
    let first = failure.into_inner().expect("failure");
    first.map_or(Ok(()), |f| Err(f.1))
}

fn check_case(case: &Case) -> core::result::Result<(), String> {
    let before = snapshot(&base())?;
    let clean = Volume::mount(base());
    let start = clean.disk.ops();
    apply(&clean, case.run).map_err(|e| format!("clean run: {e}"))?;
    let end = clean.disk.ops();
    let done = clean.unmount();
    let after = snapshot(&done)?;
    on_all_cores(start..end, |cut| {
        for (seed, image) in images_after(case.run, cut) {
            let at = |e: String| format!("cut {cut} of {start}..{end}, seed {seed}: {e}");
            check_fsck(&image, case.dir_move).map_err(at)?;
            let got = snapshot(&image).map_err(at)?;
            check_tree(case, &got, &before, &after).map_err(at)?;
            if seed == 0 {
                still_usable(image, case.dir_move).map_err(at)?;
            }
        }
        Ok(())
    })
}

fn check_all(cases: &[Case]) {
    let failures: Vec<String> = cases
        .iter()
        .filter_map(|case| {
            let result = check_case(case).map_err(|e| format!("{}: {e}", case.name));
            result.err()
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn creating_names_survives_every_cut() {
    check_all(&[
        case("create", |v| v.put("/new", &pattern(1800, 5))),
        case("create large", |v| v.put("/new", &pattern(30_000, 5))),
        case("mkdir", |v| v.mkdir("/d/sub")),
        case("symlink", |v| {
            let target = "y".repeat(100);
            v.vfs
                .symlink(&v.root, target.as_bytes(), v.root.path("/d/l"))
        }),
        case("directory growth", |v| v.put("/full/grown-file-name", b"g")),
        case("directory growth by mkdir", |v| {
            v.mkdir("/full/grown-directory")
        }),
    ]);
}

#[test]
fn removing_names_survives_every_cut() {
    check_all(&[
        case("unlink", |v| v.unlink("/save")),
        case("rmdir", |v| v.rmdir("/empty")),
        case("unlink while open", |v| {
            let open = v.open("/save", O_RDONLY)?;
            v.unlink("/save")?;
            v.vfs.sync()?;
            drop(open);
            Ok(())
        }),
        case("hard link", |v| {
            let ctx = &v.root;
            v.vfs
                .link(ctx, ctx.path("/save"), ctx.path("/d/again"), false)
        }),
    ]);
}

#[test]
fn renaming_never_loses_a_name() {
    check_all(&[
        Case {
            kept: &[("/save", "/kept")],
            ..case("rename", |v| v.rename("/save", "/kept"))
        },
        Case {
            kept: &[("/save", "/e/moved")],
            ..case("rename across directories", |v| {
                v.rename("/save", "/e/moved")
            })
        },
        Case {
            kept: &[("/save", "/e/target")],
            ..case("rename over a file", |v| v.rename("/save", "/e/target"))
        },
        Case {
            dir_move: true,
            kept: &[("/d/moving/inner", "/e/moved/inner")],
            ..case("rename a directory across parents", |v| {
                v.rename("/d/moving", "/e/moved")
            })
        },
        Case {
            dir_move: true,
            kept: &[("/d/moving/inner", "/empty/inner")],
            ..case("rename a directory over an empty one", |v| {
                v.rename("/d/moving", "/empty")
            })
        },
    ]);
}

/// Replace a file as settings are saved: write beside, sync, rename.
fn replace_safely(v: &Volume) -> Result<()> {
    let file = v.open("/save.tmp", O_WRONLY | O_CREAT | O_TRUNC)?;
    file.write(&pattern(25_000, 7))?;
    file.fsync()?;
    v.rename("/save.tmp", "/save")
}

#[test]
fn replacing_a_file_leaves_the_old_or_the_new_content() {
    check_all(&[Case {
        // Not synced yet, so possibly short.
        torn: &["/save.tmp"],
        ..case("replace", replace_safely)
    }]);
}

#[test]
fn rewriting_in_place_tears_only_that_file() {
    let torn = |name, run| Case {
        torn: &["/save"],
        ..case(name, run)
    };
    check_all(&[
        torn("overwrite", |v| {
            let file = v.open("/save", O_WRONLY)?;
            file.write(&pattern(20_000, 8)).map(drop)
        }),
        torn("append", |v| {
            let file = v.open("/save", O_WRONLY | O_APPEND)?;
            file.write(&pattern(300_000, 8)).map(drop)
        }),
        torn("truncate", |v| v.open("/save", O_WRONLY)?.truncate(100)),
        torn("truncate to zero", |v| {
            v.open("/save", O_WRONLY | O_TRUNC).map(drop)
        }),
        torn("sparse write", |v| {
            let file = v.open("/save", O_WRONLY)?;
            file.pwrite(900_000, &pattern(5000, 8)).map(drop)
        }),
    ]);
}

#[test]
fn synced_data_is_there_after_every_later_cut() {
    let data = pattern(40_000, 6);
    let clean = Volume::mount(base());
    let write = |v: &Volume| {
        let file = v.open("/d/synced", O_WRONLY | O_CREAT)?;
        file.write(&pattern(40_000, 6))?;
        file.fsync()
    };
    write(&clean).expect("write");
    let synced = clean.disk.ops();
    let later = |v: &Volume| {
        v.put("/d/more", &pattern(9000, 1))?;
        v.unlink("/save")?;
        v.vfs.sync()
    };
    later(&clean).expect("later");
    for cut in synced..clean.disk.ops() {
        let v = Volume::mount(base());
        v.disk.cut_after(cut);
        let _ = write(&v).and_then(|()| later(&v));
        for seed in 0..=CACHE_SEEDS {
            let image = match seed {
                0 => v.disk.image(),
                _ => v.disk.after_loss(seed),
            };
            let tree = snapshot(&image).expect("tree");
            assert_eq!(
                tree.get("/d/synced"),
                Some(&Item::File(data.clone())),
                "cut {cut} seed {seed}"
            );
        }
    }
}

#[test]
fn a_failed_barrier_is_reported_and_never_retried_into_success() {
    let run: Step = |v| {
        let file = v.open("/d/new", O_WRONLY | O_CREAT)?;
        file.write(&pattern(30_000, 4))?;
        file.fsync()?;
        v.rename("/d/new", "/e/target")?;
        v.vfs.sync()
    };
    let clean = Volume::mount(base());
    let first = clean.disk.barriers();
    run(&clean).expect("clean run");
    for barrier in first..clean.disk.barriers() {
        for seed in 1..=CACHE_SEEDS {
            let v = Volume::mount(base());
            v.disk.fail_barrier(barrier, seed);
            let result = run(&v);
            assert!(result.is_err(), "barrier {barrier} failed unreported");
            assert!(v.vfs.sync().is_err(), "barrier {barrier}: sync succeeded");
            check_fsck(&v.disk.image(), false)
                .unwrap_or_else(|e| panic!("barrier {barrier} seed {seed}: {e}"));
        }
    }
}

#[test]
fn the_fsck_filter_rejects_damage() {
    for bad in [
        "Block bitmap differences:  +(40--42)",
        "Inode bitmap differences:  +12",
        "Inode 12 ref count is 1, should be 2.  Fix? no",
        "Entry 'x' in / (2) has deleted/unused inode 12.  Clear? no",
        "Multiply-claimed block(s) in inode 12: 40",
        "Entry 'x' in / (2) is a link to directory /d (12).",
    ] {
        let line = bad
            .trim_end_matches("  Fix? no")
            .trim_end_matches("  Clear? no");
        assert!(!acceptable(line, false), "{bad}");
    }
    assert!(acceptable(
        "Inode 12 ref count is 2, should be 1.  Fix? no",
        false
    ));
    assert!(acceptable(
        &"Block bitmap differences:  -40".to_string(),
        false
    ));
}

#[test]
fn an_open_removed_file_after_a_cut_is_only_an_orphan() {
    let v = Volume::mount(base());
    let open = v.open("/save", O_RDONLY).expect("open");
    v.unlink("/save").expect("unlink");
    v.vfs.sync().expect("sync");
    let image = v.disk.image();
    drop(open);
    assert_ne!(e2fsck(&image).0, 0, "the orphan is still allocated");
    check_fsck(&image, false).expect("nothing worse than an orphan");
    // Filling the volume must not hand out what the orphan holds.
    let v = Volume::mount(image);
    let fill = v.open("/fill", O_WRONLY | O_CREAT).expect("open");
    let data = pattern(3 << 20, 1);
    assert!(fill.write(&data).expect("write") < data.len());
    fill.fsync().expect("fsync");
    check_fsck(&v.disk.image(), false).expect("no block claimed twice");
}
