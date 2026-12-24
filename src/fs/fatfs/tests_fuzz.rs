//! Deterministic fuzzing: mutated images must never panic or hang the driver.

use super::tests_disk::{cluster_offset, Image, Rng, TestDisk, BLOCK};
use super::tests_support::RESERVED_SECTORS;
use super::FatVolume;
use crate::fs::block_dev::{BlockDevice, BlockError};
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::time::Duration;
use std::sync::mpsc::{channel, Sender};

const SEED: u64 = 0x1057_E12F_A732;
const IMAGES: usize = 20_000;
const WORKERS: usize = 4;
/// A hang guard, well above the normal run time so a loaded host passes.
const HANG_LIMIT_SECS: u64 = 600;
/// Bounds on the tree walk, since a hostile tree can contain itself.
const MAX_DEPTH: usize = 3;
const MAX_VISITS: usize = 20;

/// Offset of the boot sector state byte.
const BOOT_STATE: usize = 65;
/// Every this many images, one is also marked not unmounted.
const DIRTY_EVERY: usize = 40;

/// A shared base image with private changes, so no image is ever copied.
struct Overlay<'a> {
    base: &'a [u8],
    changed: RefCell<BTreeMap<u64, [u8; BLOCK]>>,
}

impl BlockDevice for Overlay<'_> {
    fn read_block(&self, block: u64, buf: &mut [u8; BLOCK]) -> Result<(), BlockError> {
        if let Some(data) = self.changed.borrow().get(&block) {
            *buf = *data;
            return Ok(());
        }
        let at = block as usize * BLOCK;
        let data = self
            .base
            .get(at..at + BLOCK)
            .ok_or(BlockError::InvalidBlock)?;
        buf.copy_from_slice(data);
        Ok(())
    }

    fn write_block(&self, block: u64, buf: &[u8; BLOCK]) -> Result<(), BlockError> {
        if block >= self.total_blocks() {
            return Err(BlockError::InvalidBlock);
        }
        self.changed.borrow_mut().insert(block, *buf);
        Ok(())
    }

    fn flush(&self) -> Result<(), BlockError> {
        Ok(())
    }

    fn block_size(&self) -> usize {
        BLOCK
    }

    fn total_blocks(&self) -> u64 {
        (self.base.len() / BLOCK) as u64
    }

    fn name(&self) -> &str {
        "fuzz-disk"
    }
}

/// A volume with directories, long names and multi-cluster files.
fn seed_image() -> Image {
    let disk = TestDisk::formatted();
    let mut vol = FatVolume::mount(&disk, 0).unwrap();
    vol.create_dir("/docs").unwrap();
    vol.create_dir("/docs/deeper").unwrap();
    vol.write_file("/A.BIN", &[1; 1500]).unwrap();
    vol.write_file("/docs/a rather long file name.txt", &[2; 700])
        .unwrap();
    vol.write_file("/docs/deeper/x", &[3; 10]).unwrap();
    for i in 0..10 {
        vol.write_file(&format!("/docs/filler {i}"), b"f").unwrap();
    }
    vol.unmount().unwrap();
    disk.image()
}

/// Byte ranges that hold metadata.
fn targets(image: &Image) -> [(usize, usize); 5] {
    let fat = RESERVED_SECTORS * BLOCK;
    [
        (11, 52),
        (BLOCK, BLOCK),
        (fat, 160),
        (cluster_offset(image, 2), BLOCK),
        (cluster_offset(image, 3), 24 * BLOCK),
    ]
}

/// Damage a few metadata fields.
fn mutate(disk: &Overlay<'_>, rng: &mut Rng, targets: &[(usize, usize)]) {
    const VALUES: [u32; 10] = [
        0,
        1,
        2,
        3,
        5,
        0x0FFF_FFF7,
        0x0FFF_FFFF,
        0xFFFF_FFFF,
        0x8000,
        70_000,
    ];
    for _ in 0..1 + rng.below(6) {
        // The boot sector is hit less often: most changes to it fail the mount.
        let region = if rng.below(8) == 0 {
            0
        } else {
            1 + rng.below(targets.len() - 1)
        };
        let (start, len) = targets[region];
        let at = start + rng.below(len);
        let value = match rng.below(3) {
            0 => rng.next() as u32,
            _ => VALUES[rng.below(VALUES.len())],
        };
        let width = [1, 2, 4][rng.below(3)].min(BLOCK - at % BLOCK);
        let block = (at / BLOCK) as u64;
        let mut data = [0u8; BLOCK];
        disk.read_block(block, &mut data).unwrap();
        data[at % BLOCK..at % BLOCK + width].copy_from_slice(&value.to_le_bytes()[..width]);
        disk.write_block(block, &data).unwrap();
    }
}

fn walk(vol: &mut FatVolume<'_>, dir: &str, depth: usize, visits: &mut usize) {
    let Ok(entries) = vol.read_dir(if dir.is_empty() { "/" } else { dir }) else {
        return;
    };
    for entry in entries {
        *visits += 1;
        if *visits > MAX_VISITS {
            return;
        }
        let path = format!("{dir}/{}", entry.name);
        if !entry.is_dir {
            let _ = vol.read_file(&path);
        } else if depth < MAX_DEPTH {
            walk(vol, &path, depth + 1, visits);
        }
    }
}

/// Every kind of operation; errors are fine, panics and hangs are not.
fn exercise(vol: &mut FatVolume<'_>, rng: &mut Rng) {
    walk(vol, "", 0, &mut 0);
    let _ = vol.write_file("/docs/new file", &[7; 900]);
    let _ = vol.create_dir("/made");
    let _ = vol.append_file("/A.BIN", b"more");
    let _ = vol.rename("/docs/deeper", "/made/deeper");
    let _ = vol.rename_replace("/A.BIN", "/docs/filler 1");
    let _ = vol.remove("/docs/a rather long file name.txt");
    let _ = vol.remove("/made/deeper/x");
    if rng.below(8) == 0 {
        let _ = vol.free_clusters();
        let _ = vol.flush();
        walk(vol, "", 0, &mut 0);
    }
}

/// Set the boot sector dirty bit, so that the mount checks the volume.
fn mark_dirty(disk: &Overlay<'_>) {
    let mut boot = [0u8; BLOCK];
    disk.read_block(0, &mut boot).unwrap();
    boot[BOOT_STATE] |= 1;
    disk.write_block(0, &boot).unwrap();
}

/// Run image number `image`; true when it still mounted.
fn run_image(base: &[u8], targets: &[(usize, usize)], image: usize) -> bool {
    // Each image has its own seed, so any one of them can be replayed alone.
    let mut rng = Rng::new(SEED.wrapping_add(image as u64));
    let disk = Overlay {
        base,
        changed: RefCell::new(BTreeMap::new()),
    };
    mutate(&disk, &mut rng, targets);
    if image % DIRTY_EVERY == 0 {
        mark_dirty(&disk);
    }
    let Ok(mut vol) = FatVolume::mount(&disk, 0) else {
        return false;
    };
    exercise(&mut vol, &mut rng);
    true
}

/// Run every `WORKERS`th image from `first`, reporting how many mounted.
fn run_share(base: &[u8], targets: &[(usize, usize)], first: usize, done: &Sender<usize>) {
    let mut mounted = 0;
    for image in (first..IMAGES).step_by(WORKERS) {
        let run = || run_image(base, targets, image);
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
            Ok(ok) => mounted += usize::from(ok),
            Err(_) => panic!("image {image} panicked (seed {SEED:#x})"),
        }
    }
    let _ = done.send(mounted);
}

#[test]
fn mutated_images_never_panic_or_hang() {
    let started = std::time::Instant::now();
    let seed = seed_image();
    let targets = targets(&seed);
    let base = Arc::new(seed.to_vec());
    let (done, results) = channel();
    for first in 0..WORKERS {
        let (base, done) = (base.clone(), done.clone());
        std::thread::spawn(move || run_share(&base, &targets, first, &done));
    }
    drop(done);
    // A worker that hangs or panics never reports, which fails the receive.
    let limit = Duration::from_secs(HANG_LIMIT_SECS);
    let mounted: usize = (0..WORKERS)
        .map(|_| {
            results
                .recv_timeout(limit.saturating_sub(started.elapsed()))
                .expect("a fuzz worker panicked or hung")
        })
        .sum();
    println!(
        "FUZZ mounted {mounted} of {IMAGES} in {:?}",
        started.elapsed()
    );
    assert!(mounted > IMAGES / 2, "mutations mostly break the mount");
}
