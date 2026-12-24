//! The volume as an array of 512-byte blocks on a `BlockDevice`.
//!
//! The 512-byte block is the unit the driver assumes a power cut cannot tear,
//! whatever the sector size in the BPB says.

use super::FatError;
use crate::fs::block_dev::BlockDevice;

/// Bytes in one device block.
pub(super) const BLOCK: usize = 512;
/// One device block.
pub(super) type Block = [u8; BLOCK];

/// A volume starting at `start_lba` of a device.
#[derive(Clone, Copy)]
pub(super) struct Disk<'d> {
    dev: &'d dyn BlockDevice,
    start_lba: u64,
}

impl<'d> Disk<'d> {
    pub(super) fn new(dev: &'d dyn BlockDevice, start_lba: u64) -> Self {
        Disk { dev, start_lba }
    }

    fn lba(&self, block: u64) -> Result<u64, FatError> {
        self.start_lba.checked_add(block).ok_or(FatError::Io)
    }

    /// Read volume block `block`.
    pub(super) fn read(&self, block: u64) -> Result<Block, FatError> {
        let mut buf = [0u8; BLOCK];
        self.dev
            .read_block(self.lba(block)?, &mut buf)
            .map_err(|_| FatError::Io)?;
        Ok(buf)
    }

    /// Read `buf.len() / BLOCK` consecutive blocks.
    pub(super) fn read_run(&self, block: u64, buf: &mut [u8]) -> Result<(), FatError> {
        let count = buf.len() / BLOCK;
        self.dev
            .read_blocks(self.lba(block)?, buf, count)
            .map_err(|_| FatError::Io)
    }

    /// Write volume block `block`.
    pub(super) fn write(&self, block: u64, buf: &Block) -> Result<(), FatError> {
        self.dev
            .write_block(self.lba(block)?, buf)
            .map_err(|_| FatError::Io)
    }

    /// Write `buf.len() / BLOCK` consecutive blocks.
    pub(super) fn write_run(&self, block: u64, buf: &[u8]) -> Result<(), FatError> {
        let count = buf.len() / BLOCK;
        self.dev
            .write_blocks(self.lba(block)?, buf, count)
            .map_err(|_| FatError::Io)
    }

    /// Make every completed write durable before any later one.
    pub(super) fn barrier(&self) -> Result<(), FatError> {
        self.dev.flush().map_err(|_| FatError::Io)
    }
}
