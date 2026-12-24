//! Fault-injecting RAM disk and volume inspection helpers for the safety tests.
//! Disk images are copy-on-write: cutting a write sequence hundreds of times
//! must not copy a 34 MiB volume each time.

use super::tests_support::{formatted_image, RESERVED_SECTORS};
use super::FatVolume;
use crate::fs::block_dev::{BlockDevice, BlockError};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::ops::Range;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

pub(super) const BLOCK: usize = 512;
type Sector = [u8; BLOCK];
static ZERO_SECTOR: Sector = [0; BLOCK];

/// Bytes shared by every copy of an image.
struct Base {
    bytes: Vec<u8>,
    /// Blocks holding a non-zero byte, found on first use.
    used: OnceLock<Vec<u64>>,
}

/// A disk image: a shared immutable base and the blocks written over it.
#[derive(Clone)]
pub(super) struct Image {
    base: Arc<Base>,
    changed: BTreeMap<u64, Sector>,
}

impl From<Vec<u8>> for Image {
    fn from(bytes: Vec<u8>) -> Self {
        let used = OnceLock::new();
        Image {
            base: Arc::new(Base { bytes, used }),
            changed: BTreeMap::new(),
        }
    }
}

impl Image {
    /// The `formatted_image` volume, built once per process.
    fn formatted() -> Self {
        static FORMATTED: OnceLock<Image> = OnceLock::new();
        FORMATTED
            .get_or_init(|| Image::from(formatted_image()))
            .clone()
    }

    fn len(&self) -> usize {
        self.base.bytes.len()
    }

    /// One whole block, or `None` past the end.
    fn sector(&self, block: u64) -> Option<&[u8]> {
        if let Some(data) = self.changed.get(&block) {
            return Some(data);
        }
        let start = block as usize * BLOCK;
        self.base.bytes.get(start..start + BLOCK)
    }

    /// A copy of the bytes in `range`.
    pub(super) fn bytes(&self, range: Range<usize>) -> Vec<u8> {
        let mut out = self.base.bytes[range.clone()].to_vec();
        let blocks = (range.start / BLOCK) as u64..range.end.div_ceil(BLOCK) as u64;
        for (&block, data) in self.changed.range(blocks) {
            let at = block as usize * BLOCK;
            let (from, to) = (range.start.max(at), range.end.min(at + BLOCK));
            out[from - range.start..to - range.start].copy_from_slice(&data[from - at..to - at]);
        }
        out
    }

    /// The whole image, for code that needs one slice.
    pub(super) fn to_vec(&self) -> Vec<u8> {
        self.bytes(0..self.len())
    }

    fn patch(&mut self, at: usize, bytes: &[u8]) {
        for (i, &byte) in bytes.iter().enumerate() {
            let block = ((at + i) / BLOCK) as u64;
            let base = &self.base.bytes;
            let sector = self.changed.entry(block).or_insert_with(|| {
                let start = block as usize * BLOCK;
                let mut copy = ZERO_SECTOR;
                copy.copy_from_slice(&base[start..start + BLOCK]);
                copy
            });
            sector[(at + i) % BLOCK] = byte;
        }
    }

    /// Every block that can hold a non-zero byte, in order.
    pub(super) fn used_blocks(&self) -> BTreeSet<u64> {
        let used = self.base.used.get_or_init(|| {
            let blocks = self.base.bytes.chunks(BLOCK).enumerate();
            blocks
                // A slice comparison is a memcmp; a byte loop is slow unoptimised.
                .filter(|(_, c)| **c != ZERO_SECTOR[..c.len()])
                .map(|(i, _)| i as u64)
                .collect()
        });
        used.iter().chain(self.changed.keys()).copied().collect()
    }
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        if !Arc::ptr_eq(&self.base, &other.base) {
            return self.len() == other.len() && self.to_vec() == other.to_vec();
        }
        let mut blocks = self.changed.keys().chain(other.changed.keys());
        blocks.all(|&b| self.sector(b) == other.sector(b))
    }
}

/// RAM disk that can lose power, fail one write or barrier, or fail reads.
pub(super) struct TestDisk {
    data: RefCell<Image>,
    /// Block contents before each write that no barrier has covered yet.
    unsynced: RefCell<Vec<(u64, [u8; BLOCK], [u8; BLOCK])>>,
    pub(super) writes: Cell<usize>,
    pub(super) reads: Cell<usize>,
    pub(super) barriers: Cell<usize>,
    /// Every write and barrier after this many writes fails.
    pub(super) cut_after: Cell<usize>,
    /// Exactly the write with this index fails.
    pub(super) fail_write: Cell<usize>,
    /// Exactly the barrier with this index fails.
    pub(super) fail_barrier: Cell<usize>,
    pub(super) fail_reads: Cell<bool>,
}

impl TestDisk {
    pub(super) fn new(image: impl Into<Image>) -> Self {
        TestDisk {
            data: RefCell::new(image.into()),
            unsynced: RefCell::new(Vec::new()),
            writes: Cell::new(0),
            reads: Cell::new(0),
            barriers: Cell::new(0),
            cut_after: Cell::new(usize::MAX),
            fail_write: Cell::new(usize::MAX),
            fail_barrier: Cell::new(usize::MAX),
            fail_reads: Cell::new(false),
        }
    }

    pub(super) fn formatted() -> Self {
        Self::new(Image::formatted())
    }

    /// A snapshot of the whole disk; cheap, the base is shared.
    pub(super) fn image(&self) -> Image {
        self.data.borrow().clone()
    }

    /// A copy of the bytes in `range`.
    pub(super) fn bytes(&self, range: Range<usize>) -> Vec<u8> {
        self.data.borrow().bytes(range)
    }

    pub(super) fn patch(&self, at: usize, bytes: &[u8]) {
        self.data.borrow_mut().patch(at, bytes);
    }

    /// Stop injecting faults (power is back).
    pub(super) fn heal(&self) {
        self.cut_after.set(usize::MAX);
        self.fail_write.set(usize::MAX);
        self.fail_barrier.set(usize::MAX);
        self.fail_reads.set(false);
    }

    /// Model a volatile write cache: of the writes since the last barrier, each
    /// block keeps a pseudo-random prefix of its versions, chosen by `seed`.
    pub(super) fn lose_unsynced(&self, seed: u64) {
        let log = self.unsynced.take();
        let mut versions: BTreeMap<u64, Vec<[u8; BLOCK]>> = BTreeMap::new();
        for (block, old, new) in log {
            versions
                .entry(block)
                .or_insert_with(|| alloc::vec![old])
                .push(new);
        }
        let mut rng = Rng::new(seed);
        for (block, list) in versions {
            let keep = &list[rng.below(list.len())];
            self.patch(block as usize * BLOCK, keep);
        }
    }
}

impl BlockDevice for TestDisk {
    fn read_block(&self, block: u64, buf: &mut [u8; BLOCK]) -> Result<(), BlockError> {
        if self.fail_reads.get() {
            return Err(BlockError::ReadError);
        }
        self.reads.set(self.reads.get() + 1);
        let data = self.data.borrow();
        let sector = data.sector(block).ok_or(BlockError::InvalidBlock)?;
        buf.copy_from_slice(sector);
        Ok(())
    }

    fn write_block(&self, block: u64, buf: &[u8; BLOCK]) -> Result<(), BlockError> {
        let index = self.writes.get();
        if index >= self.cut_after.get() {
            return Err(BlockError::WriteError);
        }
        self.writes.set(index + 1);
        if index == self.fail_write.get() {
            return Err(BlockError::WriteError);
        }
        let mut data = self.data.borrow_mut();
        let mut old = ZERO_SECTOR;
        old.copy_from_slice(data.sector(block).ok_or(BlockError::InvalidBlock)?);
        self.unsynced.borrow_mut().push((block, old, *buf));
        data.changed.insert(block, *buf);
        Ok(())
    }

    fn flush(&self) -> Result<(), BlockError> {
        // Power is lost right after the last write that got through, so the
        // barrier that should cover it never completes.
        if self.writes.get() >= self.cut_after.get() {
            return Err(BlockError::WriteError);
        }
        let index = self.barriers.get();
        self.barriers.set(index + 1);
        if index == self.fail_barrier.get() {
            return Err(BlockError::WriteError);
        }
        self.unsynced.borrow_mut().clear();
        Ok(())
    }

    fn block_size(&self) -> usize {
        BLOCK
    }

    fn total_blocks(&self) -> u64 {
        (self.data.borrow().len() / BLOCK) as u64
    }

    fn name(&self) -> &str {
        "fault-disk"
    }
}

/// Small deterministic generator (xorshift64*).
pub(super) struct Rng(u64);

impl Rng {
    pub(super) fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub(super) fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub(super) fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

/// `None` is a directory, `Some` a file's content.
pub(super) type Tree = BTreeMap<String, Option<Vec<u8>>>;

/// Every path on the volume with its content; duplicate names are an error.
pub(super) fn snapshot(disk: &TestDisk) -> Result<Tree, String> {
    // Mounting a dirty volume repairs it, so look at a copy.
    let copy = TestDisk::new(disk.image());
    let mut vol = FatVolume::mount(&copy, 0).map_err(|e| format!("mount: {e:?}"))?;
    let mut tree = Tree::new();
    walk(&mut vol, "", &mut tree)?;
    Ok(tree)
}

fn walk(vol: &mut FatVolume<'_>, dir: &str, tree: &mut Tree) -> Result<(), String> {
    let path = if dir.is_empty() { "/" } else { dir };
    let entries = vol
        .read_dir(path)
        .map_err(|e| format!("list {path}: {e:?}"))?;
    for entry in entries {
        let child = format!("{dir}/{}", entry.name);
        let content = if entry.is_dir {
            None
        } else {
            let read = vol.read_file(&child);
            Some(read.map_err(|e| format!("read {child}: {e:?}"))?)
        };
        if tree.insert(child.clone(), content).is_some() {
            return Err(format!("duplicate name {child}"));
        }
        if entry.is_dir {
            walk(vol, &child, tree)?;
        }
    }
    Ok(())
}

/// Write `image` to a new sparse file under the build directory.
pub(super) fn scratch_file(tag: &str, image: &Image) -> PathBuf {
    static NEXT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/target/fat-tests"));
    std::fs::create_dir_all(&dir).expect("test image dir");
    let number = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let path = dir.join(format!("{tag}-{}-{number}.img", std::process::id()));
    write_sparse(&path, image);
    path
}

/// Run `fsck.fat -n` on `image`; returns (exit code, report without banner).
pub(super) fn fsck(image: &Image, tag: &str) -> (i32, String) {
    let path = scratch_file(tag, image);
    let tool = ["/usr/sbin/fsck.fat", "/sbin/fsck.fat"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
        .unwrap_or("fsck.fat");
    let out = Command::new(tool)
        .arg("-n")
        .arg(&path)
        .output()
        .expect("fsck.fat must be installed for the FAT safety tests");
    std::fs::remove_file(&path).expect("remove test image");
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    let report: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with("fsck.fat ") && !l.trim().is_empty())
        .collect();
    let report = report
        .join("\n")
        .replace(&path.display().to_string(), "IMG");
    (out.status.code().unwrap_or(-1), report)
}

fn write_sparse(path: &std::path::Path, image: &Image) {
    let mut file = std::fs::File::create(path).expect("create test image");
    file.set_len(image.len() as u64).expect("size test image");
    for block in image.used_blocks() {
        let start = block as usize * BLOCK;
        let end = image.len().min(start + BLOCK);
        file.seek(SeekFrom::Start(start as u64)).expect("seek");
        file.write_all(&image.bytes(start..end))
            .expect("write test image");
    }
}

/// Byte offset of data cluster `cluster` on a `formatted_image` volume.
pub(super) fn cluster_offset(image: &Image, cluster: u32) -> usize {
    let fat = fat_sectors(image);
    (RESERVED_SECTORS + 2 * fat + cluster as usize - 2) * BLOCK
}

/// The FAT size field of the boot sector.
fn fat_sectors(image: &Image) -> usize {
    let field = image.bytes(36..40);
    u32::from_le_bytes([field[0], field[1], field[2], field[3]]) as usize
}

/// Set a FAT entry in both copies of a `formatted_image` volume.
pub(super) fn set_fat(disk: &TestDisk, cluster: u32, value: u32) {
    let fat = fat_sectors(&disk.data.borrow());
    for copy in 0..2 {
        let at = (RESERVED_SECTORS + copy * fat) * BLOCK + cluster as usize * 4;
        disk.patch(at, &value.to_le_bytes());
    }
}

/// Assert a volume is completely clean for `fsck.fat`.
pub(super) fn assert_clean(disk: &TestDisk, tag: &str) {
    let (code, report) = fsck(&disk.image(), tag);
    assert_eq!(code, 0, "fsck.fat for {tag}:\n{report}");
}
