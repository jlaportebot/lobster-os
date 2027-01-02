//! Boot-time mount of the persistent disk (QEMU `lobster-vd0`) and the
//! persistent prefix map that sits on top of it.

use crate::drivers::lobster_storage::LobsterDisk;
use crate::fs::block_dev::{self, BlockDevice, BlockError};
use crate::fs::prefix_map;
use crate::println;
use crate::vfs::mount::MountFlags;
use alloc::sync::Arc;

/// Bytes per block-device sector, for the size line in the boot log.
const SECTOR_BYTES: u64 = 512;
/// Bytes per mebibyte, for the size line in the boot log.
const MIB: u64 = 1024 * 1024;

/// Zero-sized wrapper around the static `LobsterDisk` for `Arc<dyn BlockDevice>`.
struct StaticLobsterDisk(&'static LobsterDisk);

impl BlockDevice for StaticLobsterDisk {
    fn read_block(&self, block: u64, buf: &mut [u8; 512]) -> Result<(), BlockError> {
        self.0.read_block(block, buf)
    }

    fn write_block(&self, block: u64, buf: &[u8; 512]) -> Result<(), BlockError> {
        self.0.write_block(block, buf)
    }

    fn read_blocks(
        &self,
        start_block: u64,
        buf: &mut [u8],
        count: usize,
    ) -> Result<(), BlockError> {
        self.0.read_blocks(start_block, buf, count)
    }

    fn write_blocks(&self, start_block: u64, buf: &[u8], count: usize) -> Result<(), BlockError> {
        self.0.write_blocks(start_block, buf, count)
    }

    fn block_size(&self) -> usize {
        self.0.block_size()
    }

    fn total_blocks(&self) -> u64 {
        self.0.total_blocks()
    }

    fn flush(&self) -> Result<(), BlockError> {
        self.0.flush()
    }

    fn name(&self) -> &str {
        self.0.name()
    }
}

/// Detect the paravirtual disk, mount its whole-disk ext2 volume at
/// `/sd` and turn on the persistent prefix map. Must run right after
/// `vfs::init()` and before anything reads or writes `/etc` or `/var`.
/// Returns whether the disk is mounted; without one everything stays RAM.
pub fn mount() -> bool {
    println!("[vd] Probing lobster-vd0 (paravirtual disk)...");
    let Some(blocks) = crate::drivers::lobster_storage::detect() else {
        if let Some(sdhci_base) = crate::drivers::pi5::devices().sdhci_base {
            return mount_pi5_sdhci(sdhci_base);
        }
        println!("[vd] no paravirtual disk (LBST_DISKIMG unset)");
        return false;
    };
    crate::drivers::lobster_storage::TOTAL_BLOCKS
        .store(blocks, core::sync::atomic::Ordering::Relaxed);
    static DISK: LobsterDisk = LobsterDisk::new();
    let index = match block_dev::register_device(&DISK) {
        Ok(index) => index,
        Err(e) => {
            println!("[vd] register failed: {:?}", e);
            return false;
        }
    };
    println!(
        "[vd] lobster-vd0: {} blocks ({} MB) registered as device {}",
        blocks,
        blocks * SECTOR_BYTES / MIB,
        index
    );
    let Some(cache) = crate::vfs::api::page_cache() else {
        println!("[ext2] /sd mount failed: VFS not initialized");
        return false;
    };
    let dev = Arc::new(StaticLobsterDisk(&DISK));
    let ext2_fs = match crate::vfs::ext2::Ext2Fs::mount(dev, 0, cache) {
        Ok(fs) => fs,
        Err(e) => {
            println!("[ext2] /sd mount failed: {:?}", e);
            return false;
        }
    };
    if let Err(e) =
        crate::vfs::api::mount_fs(prefix_map::BACKING_ROOT, ext2_fs, MountFlags::default())
    {
        println!("[ext2] /sd mount attach failed: {:?}", e);
        return false;
    }
    let active = prefix_map::enable();
    println!(
        "[ext2] persistent /sd mounted from lobster-vd0 ({} prefixes on disk)",
        active
    );
    true
}

fn mount_pi5_sdhci(base: u64) -> bool {
    let mut dev = crate::drivers::pi5::sdhci::Bcm2712Sdhci::new(base, 0, true);
    if let Err(e) = dev.init_card() {
        println!("[pi5-sdhci] card init failed at {:#x}: {:?}", base, e);
        return false;
    }
    let Some(cache) = crate::vfs::api::page_cache() else {
        println!("[pi5-sdhci] /sd mount failed: VFS not initialized");
        return false;
    };
    let ext2_fs = match crate::vfs::ext2::Ext2Fs::mount(Arc::new(dev), 0, cache) {
        Ok(fs) => fs,
        Err(e) => {
            println!("[pi5-sdhci] /sd mount failed: {:?}", e);
            return false;
        }
    };
    if let Err(e) =
        crate::vfs::api::mount_fs(prefix_map::BACKING_ROOT, ext2_fs, MountFlags::default())
    {
        println!("[pi5-sdhci] /sd mount attach failed: {:?}", e);
        return false;
    }
    let active = prefix_map::enable();
    println!(
        "[pi5-sdhci] persistent /sd mounted from sdhci0 ({} prefixes on disk)",
        active
    );
    true
}
