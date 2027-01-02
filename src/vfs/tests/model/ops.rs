//! The operations, their results, and the seeded generator.

use super::reference::Reference;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Directories above the sandbox, so that `..` cannot leave the test's tree.
pub const PADDING: [&str; 8] = ["p1", "p2", "p3", "p4", "p5", "p6", "p7", "box"];
pub const SLOTS: usize = 4;

#[derive(Debug, Clone)]
pub enum Op {
    Mkdir(String),
    Rmdir(String),
    Unlink(String),
    Rename(String, String),
    Link(String, String),
    Symlink(String, String),
    Readlink(String),
    Stat(String, bool),
    Readdir(String),
    Chmod(String, u32),
    /// Change owner and group, each left alone, kept as it is, or given to
    /// somebody else.
    Chown(String, Owner, Owner),
    /// Set both times to now, or to a given second.
    Utimes(String, Option<u64>),
    Truncate(String, u64),
    Open(usize, String, u32),
    Close(usize),
    Read(usize, usize),
    Write(usize, u8, usize),
    Pread(usize, u64, usize),
    Pwrite(usize, u64, u8, usize),
    Seek(usize, i64, u8),
    Ftruncate(usize, u64),
    Fstat(usize),
}

#[derive(Debug, Clone, Copy)]
pub enum Owner {
    Keep,
    Own,
    Other,
}

impl Owner {
    pub fn id(self, own: u32) -> Option<u32> {
        match self {
            Owner::Keep => None,
            Owner::Own => Some(own),
            Owner::Other => Some(OTHER_ID),
        }
    }
}

/// A user and group that the caller of the lists is not.
const OTHER_ID: u32 = 54_321;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Num(u64),
    Data(Vec<u8>),
    Names(Vec<Vec<u8>>),
    /// `st_mode`, `st_nlink` and `st_size` (0 for a directory, whose size is
    /// each file system's own business).
    Stat(u32, u64, u64),
    Err(i32),
}

pub trait World {
    fn apply(&mut self, op: &Op) -> Outcome;
}

/// Paths the generator remembers as probably existing.
const KNOWN: usize = 24;
/// Longest remembered path, so that `..` stays far below the sandbox's top.
const KNOWN_DEPTH: usize = 4;

/// What a remembered path named when it was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Dir,
    File,
    Link,
}

/// xorshift64*, and a memory of what earlier operations made, so that later
/// ones mostly meet existing names and open slots. The memory only steers the
/// choice; results are judged by the two worlds.
struct Rng {
    state: u64,
    known: Vec<(String, Kind)>,
    open: [bool; SLOTS],
}

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.state ^= self.state >> 12;
        self.state ^= self.state << 25;
        self.state ^= self.state >> 27;
        (self.state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) % n
    }

    fn pick<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.below(of.len() as u64) as usize]
    }

    fn random_path(&mut self, depth: u64) -> String {
        const NAMES: [&str; 12] = ["a", "a", "a", "b", "b", "b", "c", "c", "d", "d", ".", ".."];
        let mut path = String::from(*self.pick(&NAMES[..10]));
        // Short paths more often: deep ones rarely exist.
        for _ in 0..self.below(depth).min(self.below(depth)) {
            path = format!("{path}/{}", self.pick(&NAMES));
        }
        if self.below(10) == 0 {
            path.push('/');
        }
        path
    }

    fn remembered(&mut self, want: Option<Kind>) -> Option<String> {
        let of: Vec<usize> = (0..self.known.len())
            .filter(|&i| want.is_none_or(|kind| self.known[i].1 == kind))
            .collect();
        if of.is_empty() {
            return None;
        }
        let at = *self.pick(&of);
        Some(self.known[at].0.clone())
    }

    /// Mostly a remembered name of the wanted kind; sometimes any remembered
    /// one, something under it, or a random path, to keep the errors coming.
    fn path(&mut self, want: Option<Kind>) -> String {
        let want = want.filter(|_| self.below(8) != 0);
        let found = self.remembered(want);
        match found {
            Some(path) if self.below(8) != 0 => match self.below(12) {
                0 => format!("{path}/{}", self.pick(&["a", "b", "c", ".", ".."])),
                1 => format!("{path}/"),
                _ => path,
            },
            _ => self.random_path(3),
        }
    }

    /// A name for something to be made: mostly in a remembered directory.
    fn new_path(&mut self) -> String {
        if self.below(6) == 0 {
            return self.path(None);
        }
        let name = *self.pick(&["a", "b", "c", "d"]);
        match self.remembered(Some(Kind::Dir)) {
            Some(dir) if self.below(2) == 0 => format!("{dir}/{name}"),
            _ => name.into(),
        }
    }

    /// Mostly a slot with an open file.
    fn slot(&mut self) -> usize {
        let open: Vec<usize> = (0..SLOTS).filter(|&s| self.open[s]).collect();
        if open.is_empty() || self.below(8) == 0 {
            return self.below(SLOTS as u64) as usize;
        }
        *self.pick(&open)
    }

    fn remember(&mut self, path: &str, steer: &mut Reference) {
        let path = path.trim_end_matches('/');
        let kind = match steer.apply(&Op::Stat(path.into(), false)) {
            Outcome::Stat(mode, ..) if mode & 0o170000 == 0o040000 => Kind::Dir,
            Outcome::Stat(mode, ..) if mode & 0o170000 == 0o120000 => Kind::Link,
            Outcome::Stat(..) => Kind::File,
            _ => return,
        };
        self.forget(path);
        if path.split('/').count() > KNOWN_DEPTH {
            return;
        }
        if self.known.len() == KNOWN {
            let at = self.below(KNOWN as u64) as usize;
            self.known.swap_remove(at);
        }
        self.known.push((path.into(), kind));
    }

    fn forget(&mut self, path: &str) {
        self.known.retain(|k| k.0 != path.trim_end_matches('/'));
    }

    /// Learn from an operation the reference model accepted.
    fn learn(&mut self, op: &Op, steer: &mut Reference) {
        match op {
            Op::Mkdir(p) | Op::Symlink(_, p) | Op::Link(_, p) => self.remember(p, steer),
            Op::Rmdir(p) | Op::Unlink(p) => self.forget(p),
            Op::Rename(a, b) => {
                self.forget(a);
                self.remember(b, steer);
            }
            Op::Open(slot, p, _) => {
                self.open[*slot] = true;
                self.remember(p, steer);
            }
            Op::Close(slot) => self.open[*slot] = false,
            _ => {}
        }
    }

    fn flags(&mut self) -> u32 {
        use crate::vfs::open::flags::*;
        let mut flags = *self.pick(&[O_RDONLY, O_WRONLY, O_RDWR, O_RDWR, O_RDWR]);
        let extras = [
            (O_CREAT, 2),
            (O_EXCL, 8),
            (O_TRUNC, 6),
            (O_APPEND, 5),
            (O_DIRECTORY, 16),
            (O_NOFOLLOW, 10),
        ];
        for (flag, one_in) in extras {
            if self.below(one_in) == 0 {
                flags |= flag;
            }
        }
        flags
    }

    /// Mostly within a page or two, sometimes across several.
    fn length(&mut self) -> usize {
        let limit = *self.pick(&[8, 40, 40, 5000, 13000]);
        self.below(limit) as usize
    }

    fn chmod(&mut self) -> Op {
        let mode = *self.pick(&[
            0o755, 0o755, 0o755, 0o700, 0o644, 0o500, 0o300, 0o1777, 0o6755, 0o6745, 0,
        ]);
        Op::Chmod(self.path(None), mode)
    }

    /// The operations that depend on who asks: the permission lists only.
    fn attr_op(&mut self) -> Op {
        const OWNERS: [Owner; 4] = [Owner::Keep, Owner::Keep, Owner::Own, Owner::Other];
        let path = self.path(None);
        match self.below(6) {
            0 => Op::Chown(path, *self.pick(&OWNERS), *self.pick(&OWNERS)),
            1 => Op::Utimes(path, (self.below(2) == 0).then(|| self.below(1000))),
            2 => Op::Truncate(path, self.below(9000)),
            _ => self.chmod(),
        }
    }

    fn name_op(&mut self, perms: bool) -> Op {
        let (dir, file, link) = (Some(Kind::Dir), Some(Kind::File), Some(Kind::Link));
        match self.below(if perms { 13 } else { 11 }) {
            0 | 1 => Op::Mkdir(self.new_path()),
            2 => Op::Rmdir(self.path(dir)),
            3 => Op::Unlink(self.path(file)),
            4 | 5 => self.rename(),
            6 => Op::Link(self.path(file), self.new_path()),
            7 => Op::Symlink(self.random_path(2), self.new_path()),
            8 => Op::Readlink(self.path(link)),
            9 => Op::Stat(self.path(None), self.below(2) == 0),
            10 => Op::Readdir(self.path(dir)),
            _ => self.attr_op(),
        }
    }

    /// Half the time onto an existing name of the same kind.
    fn rename(&mut self) -> Op {
        let kind = *self.pick(&[Kind::Dir, Kind::File, Kind::File]);
        let from = self.path(Some(kind));
        let to = if self.below(2) == 0 {
            self.path(Some(kind))
        } else {
            self.new_path()
        };
        Op::Rename(from, to)
    }

    fn open(&mut self) -> Op {
        use crate::vfs::open::flags::{O_CREAT, O_DIRECTORY};
        let slot = self.below(SLOTS as u64) as usize;
        let flags = self.flags();
        let path = if flags & O_CREAT != 0 && self.below(2) == 0 {
            self.new_path()
        } else if flags & O_DIRECTORY != 0 {
            self.path(Some(Kind::Dir))
        } else {
            self.path(Some(Kind::File))
        };
        Op::Open(slot, path, flags)
    }

    fn file_op(&mut self) -> Op {
        let byte = b'a' + self.below(26) as u8;
        let kind = self.below(15);
        if kind < 4 {
            return self.open();
        }
        let slot = self.slot();
        match kind {
            4 => Op::Close(slot),
            5 | 6 => Op::Read(slot, self.length()),
            7 | 8 => Op::Write(slot, byte, self.length()),
            9 => Op::Pread(slot, self.below(10000), self.length()),
            10 => Op::Pwrite(slot, self.below(10000), byte, self.length()),
            11 => Op::Seek(slot, self.below(9000) as i64 - 500, self.below(3) as u8),
            12 => Op::Ftruncate(slot, self.below(9000)),
            _ => Op::Fstat(slot),
        }
    }
}

/// Every list starts with a small tree and two open files, so that the random
/// part has something to work on from its first step.
fn opening() -> Vec<Op> {
    use crate::vfs::open::flags::{O_CREAT, O_RDWR};
    vec![
        Op::Mkdir("a".into()),
        Op::Mkdir("a/b".into()),
        Op::Open(0, "c".into(), O_CREAT | O_RDWR),
        Op::Write(0, b'x', 6000),
        Op::Open(1, "a/d".into(), O_CREAT | O_RDWR),
        Op::Write(1, b'y', 40),
        Op::Link("c".into(), "a/c".into()),
        Op::Symlink("b".into(), "a/a".into()),
    ]
}

/// The list of `seed`; `perms` adds the permission-dependent operations.
pub fn generate(seed: u64, count: usize, perms: bool) -> Vec<Op> {
    let mut rng = Rng {
        state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
        known: Vec::new(),
        open: [false; SLOTS],
    };
    let mut steer = Reference::new();
    let start = opening();
    let rest = count - start.len();
    let mut learn = |rng: &mut Rng, op: &Op| {
        // The model has no permissions, so these teach it nothing.
        let skipped = matches!(
            op,
            Op::Chmod(..) | Op::Chown(..) | Op::Utimes(..) | Op::Truncate(..)
        );
        if !skipped && !matches!(steer.apply(op), Outcome::Err(_)) {
            rng.learn(op, &mut steer);
        }
    };
    start.iter().for_each(|op| learn(&mut rng, op));
    start
        .into_iter()
        .chain((0..rest).map(|_| {
            let op = if rng.below(2) == 0 {
                rng.name_op(perms)
            } else {
                rng.file_op()
            };
            learn(&mut rng, &op);
            op
        }))
        .collect()
}
