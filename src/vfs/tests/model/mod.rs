//! Random operation lists, run on the file layer and on a second opinion: a
//! plain in-memory reference here, and the host's Linux in [`host`].

#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
mod host;
mod ops;
mod reference;
mod vfs_world;

use ops::{generate, Op, Outcome, World};

/// Seeds of every list. Fixed, so that a failure repeats.
const SEEDS: core::ops::Range<u64> = 1..161;
const OPS_PER_SEED: usize = 120;

/// A rename of a non-directory onto an ancestor of it, either of them named
/// with a trailing slash,
/// has two errors to report, and Linux versions differ in which comes
/// first: `ENOTDIR` (ours, and 6.18's) or `ENOTEMPTY`. Neither changes anything.
fn either_order(op: &Op, ours: &Outcome, theirs: &Outcome) -> bool {
    matches!(op, Op::Rename(from, to) if from.ends_with('/') || to.ends_with('/'))
        && (ours, theirs) == (&Outcome::Err(20), &Outcome::Err(39))
}

/// Run one list on both worlds and stop at the first difference.
fn compare(seed: u64, list: &[Op], ours: &mut dyn World, theirs: &mut dyn World) {
    for (step, op) in list.iter().enumerate() {
        let (a, b) = (ours.apply(op), theirs.apply(op));
        assert!(
            a == b || either_order(op, &a, &b),
            "seed {seed} step {step} {op:?}\n vfs: {a:?}\n ref: {b:?}\n before: {:#?}",
            &list[step.saturating_sub(12)..step]
        );
    }
}

/// How much of the real work the lists reach, measured on the model.
#[derive(Debug, Default)]
struct Reach {
    successes: usize,
    bytes_read: usize,
    writes: usize,
    truncates: usize,
    renames_over: usize,
}

impl Reach {
    fn add(&mut self, op: &Op, world: &mut reference::Reference) {
        let over = matches!(op, Op::Rename(_, to) if world.apply(&Op::Stat(to.clone(), false))
            != Outcome::Err(2));
        match (op, world.apply(op)) {
            (_, Outcome::Err(_)) => return,
            (Op::Read(..) | Op::Pread(..), Outcome::Data(data)) => self.bytes_read += data.len(),
            (Op::Write(_, _, len) | Op::Pwrite(_, _, _, len), _) if *len > 0 => self.writes += 1,
            (Op::Ftruncate(..), _) => self.truncates += 1,
            (Op::Rename(..), _) if over => self.renames_over += 1,
            _ => {}
        }
        self.successes += 1;
    }
}

#[test]
fn random_operations_match_the_reference_model() {
    for seed in SEEDS {
        let list = generate(seed, OPS_PER_SEED, false);
        let mut ours = vfs_world::VfsWorld::as_root();
        let mut theirs = reference::Reference::new();
        compare(seed, &list, &mut ours, &mut theirs);
    }
}

#[test]
fn the_generator_mostly_reaches_real_work() {
    let mut reach = Reach::default();
    for seed in SEEDS {
        let mut world = reference::Reference::new();
        for op in generate(seed, OPS_PER_SEED, false) {
            reach.add(&op, &mut world);
        }
    }
    let all = SEEDS.count() * OPS_PER_SEED;
    assert!(reach.successes * 2 > all, "{reach:?} of {all}");
    assert!(reach.bytes_read > 100_000, "{reach:?}");
    assert!(reach.writes > all / 50, "{reach:?}");
    assert!(reach.truncates > all / 100, "{reach:?}");
    assert!(reach.renames_over > all / 500, "{reach:?}");
}

#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
#[test]
fn random_operations_match_the_hosts_linux() {
    for seed in SEEDS {
        let list = generate(seed, OPS_PER_SEED, true);
        let mut theirs = host::Host::new(seed);
        let mut ours = vfs_world::VfsWorld::as_user(theirs.identity());
        compare(seed, &list, &mut ours, &mut theirs);
    }
}
