//! A copy-on-write disk with faults, images made by `mke2fs`, and `e2fsck`.

use crate::fs::block_dev::{BlockDevice, BlockError};
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

pub const SECTOR: usize = 512;
const CHUNK: usize = 4096;
type Chunk = Arc<[u8; CHUNK]>;

/// A sparse image. Clones share every chunk until one of them writes to it.
#[derive(Clone)]
pub struct Image {
    len: u64,
    chunks: BTreeMap<u64, Chunk>,
}

impl Image {
    fn sector(&self, sector: u64) -> [u8; SECTOR] {
        let mut out = [0; SECTOR];
        let (chunk, at) = split(sector);
        if let Some(data) = self.chunks.get(&chunk) {
            out.copy_from_slice(&data[at..at + SECTOR]);
        }
        out
    }

    fn set_sector(&mut self, sector: u64, data: &[u8; SECTOR]) {
        let (chunk, at) = split(sector);
        let slot = self
            .chunks
            .entry(chunk)
            .or_insert_with(|| Arc::new([0; CHUNK]));
        Arc::make_mut(slot)[at..at + SECTOR].copy_from_slice(data);
    }

    fn load(path: &Path) -> Image {
        let mut file = std::fs::File::open(path).expect("open image");
        let len = file.metadata().expect("image size").len();
        let mut chunks = BTreeMap::new();
        let mut buf = [0; CHUNK];
        for index in 0..len / CHUNK as u64 {
            file.read_exact(&mut buf).expect("read image");
            if buf.iter().any(|&b| b != 0) {
                chunks.insert(index, Arc::new(buf));
            }
        }
        Image { len, chunks }
    }

    fn save(&self, path: &Path) {
        let mut file = std::fs::File::create(path).expect("create image");
        file.set_len(self.len).expect("size image");
        for (&index, data) in &self.chunks {
            file.seek(SeekFrom::Start(index * CHUNK as u64))
                .expect("seek");
            file.write_all(&data[..]).expect("write image");
        }
    }

    /// Whether two images hold the same bytes.
    pub fn same(&self, other: &Image) -> bool {
        let keys = self.chunks.keys().chain(other.chunks.keys());
        let zero = Arc::new([0; CHUNK]);
        keys.into_iter().all(|k| {
            self.chunks.get(k).unwrap_or(&zero)[..] == other.chunks.get(k).unwrap_or(&zero)[..]
        })
    }
}

fn split(sector: u64) -> (u64, usize) {
    let per = (CHUNK / SECTOR) as u64;
    (sector / per, (sector % per) as usize * SECTOR)
}

struct State {
    image: Image,
    /// Writes since the last barrier: sector, old and new content.
    unsynced: Vec<(u64, [u8; SECTOR], [u8; SECTOR])>,
    /// Writes and barriers asked for so far.
    ops: usize,
    barriers: usize,
    /// From this operation on, writes and barriers fail: the power is gone.
    cut_at: usize,
    /// This barrier fails once, after losing unsynced writes by the seed.
    fail_barrier: Option<(usize, u64)>,
}

pub struct TestDisk {
    state: Mutex<State>,
}

/// Keep one of the versions of each sector written since the last barrier.
fn lose(state: &mut State, seed: u64) {
    let mut versions: BTreeMap<u64, Vec<[u8; SECTOR]>> = BTreeMap::new();
    for (sector, old, new) in state.unsynced.drain(..) {
        versions
            .entry(sector)
            .or_insert_with(|| alloc::vec![old])
            .push(new);
    }
    let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    for (sector, list) in versions {
        rng ^= rng >> 12;
        rng ^= rng << 25;
        rng ^= rng >> 27;
        let pick = (rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as usize % list.len();
        state.image.set_sector(sector, &list[pick]);
    }
}

impl TestDisk {
    pub fn new(image: Image) -> Arc<TestDisk> {
        Arc::new(TestDisk {
            state: Mutex::new(State {
                image,
                unsynced: Vec::new(),
                ops: 0,
                barriers: 0,
                cut_at: usize::MAX,
                fail_barrier: None,
            }),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn image(&self) -> Image {
        self.state().image.clone()
    }

    pub fn ops(&self) -> usize {
        self.state().ops
    }

    pub fn barriers(&self) -> usize {
        self.state().barriers
    }

    pub fn cut_after(&self, ops: usize) {
        self.state().cut_at = ops;
    }

    pub fn fail_barrier(&self, index: usize, seed: u64) {
        self.state().fail_barrier = Some((index, seed));
    }

    /// The image with the volatile write cache lost as `seed` chooses.
    pub fn after_loss(&self, seed: u64) -> Image {
        let state = self.state();
        let mut copy = State {
            image: state.image.clone(),
            unsynced: state.unsynced.clone(),
            ..*state
        };
        lose(&mut copy, seed);
        copy.image
    }
}

impl BlockDevice for TestDisk {
    fn read_block(&self, block: u64, buf: &mut [u8; SECTOR]) -> Result<(), BlockError> {
        let state = self.state();
        if (block + 1) * SECTOR as u64 > state.image.len {
            return Err(BlockError::InvalidBlock);
        }
        *buf = state.image.sector(block);
        Ok(())
    }

    fn write_block(&self, block: u64, buf: &[u8; SECTOR]) -> Result<(), BlockError> {
        let mut state = self.state();
        if state.ops >= state.cut_at {
            return Err(BlockError::WriteError);
        }
        if (block + 1) * SECTOR as u64 > state.image.len {
            return Err(BlockError::InvalidBlock);
        }
        state.ops += 1;
        let old = state.image.sector(block);
        state.unsynced.push((block, old, *buf));
        state.image.set_sector(block, buf);
        Ok(())
    }

    fn flush(&self) -> Result<(), BlockError> {
        let mut state = self.state();
        if state.ops >= state.cut_at {
            return Err(BlockError::WriteError);
        }
        state.ops += 1;
        let index = state.barriers;
        state.barriers += 1;
        if let Some((_, seed)) = state.fail_barrier.filter(|f| f.0 == index) {
            lose(&mut state, seed);
            return Err(BlockError::WriteError);
        }
        state.unsynced.clear();
        Ok(())
    }

    fn block_size(&self) -> usize {
        SECTOR
    }

    fn total_blocks(&self) -> u64 {
        self.state().image.len / SECTOR as u64
    }

    fn name(&self) -> &str {
        "ext2-test"
    }
}

fn scratch(tag: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    // Images are short-lived and many: keep them in RAM where there is a place.
    let shm = Path::new("/dev/shm");
    let dir = match shm.is_dir() {
        true => shm.join("lobster-ext2-tests"),
        false => PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/target/ext2-tests")),
    };
    std::fs::create_dir_all(&dir).expect("test image dir");
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    dir.join(format!("{tag}-{}-{number}", std::process::id()))
}

fn tool(name: &str) -> PathBuf {
    let sbin = Path::new("/usr/sbin").join(name);
    match sbin.exists() {
        true => sbin,
        false => PathBuf::from(name),
    }
}

/// A new ext2 volume of `kib` KiB, made by `mke2fs` with `options`.
pub fn mke2fs(kib: u64, options: &[&str]) -> Image {
    let path = scratch("mke2fs");
    let out = Command::new(tool("mke2fs"))
        .args(["-q", "-F", "-t", "ext2"])
        .args(options)
        .arg(&path)
        .arg(format!("{kib}k"))
        .output()
        .expect("mke2fs must be installed for the ext2 tests");
    assert!(out.status.success(), "mke2fs: {out:?}");
    let image = Image::load(&path);
    std::fs::remove_file(&path).expect("remove image");
    image
}

/// The exit code of `e2fsck -fn` and what it printed.
pub fn e2fsck(image: &Image) -> (i32, String) {
    let path = scratch("fsck");
    image.save(&path);
    let out = Command::new(tool("e2fsck"))
        .arg("-fn")
        .arg(&path)
        .output()
        .expect("e2fsck must be installed for the ext2 tests");
    std::fs::remove_file(&path).expect("remove image");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    let text = text.replace(&path.display().to_string(), "IMG");
    (out.status.code().unwrap_or(-1), text)
}

/// What `debugfs` prints for `command`.
pub fn debugfs(image: &Image, command: &str) -> Vec<u8> {
    let path = scratch("debugfs");
    image.save(&path);
    let out = Command::new(tool("debugfs"))
        .args(["-R", command])
        .arg(&path)
        .output()
        .expect("debugfs must be installed for the ext2 tests");
    std::fs::remove_file(&path).expect("remove image");
    out.stdout
}
