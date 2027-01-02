//! Real BCM2712 SDHCI 3.0/4.0 block driver (`brcm,bcm2712-sdhci`).
//!
//! Provides pure command/response/status helpers (host-testable) and a
//! `Bcm2712Sdhci` struct implementing [`crate::fs::block_dev::BlockDevice`]
//! using 512-byte PIO transfers.

use crate::fs::block_dev::{BlockDevice, BlockError};

/// Device tree compatible strings for BCM2712 SDHCI controllers.
pub const COMPAT_SDHCI: &str = "brcm,bcm2712-sdhci";
pub const COMPAT_SDHCI_C0: &str = "brcm,bcm2712-sdhci-c0";

/// Standard SDHCI register offsets.
pub const SDHCI_ARGUMENT: usize = 0x08;
pub const SDHCI_TRANSFER_MODE: usize = 0x0c;
pub const SDHCI_COMMAND: usize = 0x0e;
pub const SDHCI_RESPONSE0: usize = 0x10;
pub const SDHCI_BUFFER: usize = 0x20;
pub const SDHCI_PRESENT_STATE: usize = 0x24;
pub const SDHCI_HOST_CONTROL: usize = 0x28;
pub const SDHCI_POWER_CONTROL: usize = 0x29;
pub const SDHCI_CLOCK_CONTROL: usize = 0x2c;
pub const SDHCI_SOFTWARE_RESET: usize = 0x2f;
pub const SDHCI_INT_STATUS: usize = 0x30;
pub const SDHCI_INT_ENABLE: usize = 0x34;
pub const SDHCI_SIGNAL_ENABLE: usize = 0x38;

/// Standard SDHCI transfer mode and command flags.
pub const TRNS_READ: u16 = 1 << 4;
pub const CMD_RESP_NONE: u16 = 0x00;
pub const CMD_RESP_LONG: u16 = 0x01;
pub const CMD_RESP_SHORT: u16 = 0x02;
pub const CMD_RESP_SHORT_BUSY: u16 = 0x03;
pub const CMD_CRC: u16 = 1 << 3;
pub const CMD_INDEX: u16 = 1 << 4;
pub const CMD_DATA: u16 = 1 << 5;

/// `PRESENT_STATE` bits.
pub const STATE_CMD_INHIBIT: u32 = 1 << 0;
pub const STATE_DAT_INHIBIT: u32 = 1 << 1;
pub const STATE_CARD_INSERTED: u32 = 1 << 16;

/// `INT_STATUS` bits.
pub const INT_CMD_COMPLETE: u32 = 1 << 0;
pub const INT_XFER_COMPLETE: u32 = 1 << 1;
pub const INT_BUFFER_WRITE_READY: u32 = 1 << 4;
pub const INT_BUFFER_READ_READY: u32 = 1 << 5;
pub const INT_ERROR: u32 = 1 << 15;

/// `SOFTWARE_RESET` bits.
pub const RESET_ALL: u8 = 0x01;

/// Standard SD sector size in bytes.
pub const SECTOR_SIZE: usize = 512;

/// Bounded polling limit for MMIO waits.
const POLL_LIMIT: u32 = 100_000;

/// Encodes an SDHCI command index and flags into the 16-bit `COMMAND` register.
#[must_use]
pub const fn encode_command(cmd_index: u8, flags: u16) -> u16 {
    ((cmd_index as u16) << 8) | (flags & 0xff)
}

/// Extracts the 16-bit Relative Card Address (RCA) from an R6 response.
#[must_use]
pub const fn decode_r6_rca(response0: u32) -> u16 {
    (response0 >> 16) as u16
}

/// Returns true if an OCR value indicates a ready SDHC/SDXC card.
#[must_use]
pub const fn is_ocr_ready(ocr: u32) -> bool {
    (ocr & (1 << 31)) != 0
}

/// Returns true if an OCR value indicates High Capacity (block-addressed) media.
#[must_use]
pub const fn is_ocr_high_capacity(ocr: u32) -> bool {
    (ocr & (1 << 30)) != 0
}

/// Returns true if `INT_STATUS` reports an error condition.
#[must_use]
pub const fn has_int_error(status: u32) -> bool {
    (status & INT_ERROR) != 0
}

/// Discover the BCM2712 SDHCI base address from FDT.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn discover_base(fdt: &crate::dtb::Fdt<'_>) -> Option<u64> {
    if let Some(node) = crate::platform::match_compatible(fdt, COMPAT_SDHCI) {
        return node.first_reg().map(|r| r.base);
    }
    crate::platform::match_compatible(fdt, COMPAT_SDHCI_C0)?
        .first_reg()
        .map(|r| r.base)
}

/// BCM2712 SDHCI block device handle backed by a mapped MMIO register base.
pub struct Bcm2712Sdhci {
    base: u64,
    total_blocks: u64,
    high_capacity: bool,
}

impl Bcm2712Sdhci {
    /// Creates a new SDHCI device handle for `base`.
    #[must_use]
    pub const fn new(base: u64, total_blocks: u64, high_capacity: bool) -> Self {
        Self {
            base,
            total_blocks,
            high_capacity,
        }
    }

    fn read32(&self, off: usize) -> u32 {
        let ptr = (self.base as usize + off) as *const u32;
        // SAFETY: `self.base` is a validated, mapped BCM2712 SDHCI MMIO block.
        unsafe { core::ptr::read_volatile(ptr) }
    }

    fn write32(&self, off: usize, val: u32) {
        let ptr = (self.base as usize + off) as *mut u32;
        // SAFETY: `self.base` is a validated, mapped BCM2712 SDHCI MMIO block.
        unsafe { core::ptr::write_volatile(ptr, val) };
    }

    fn write16(&self, off: usize, val: u16) {
        let ptr = (self.base as usize + off) as *mut u16;
        // SAFETY: `self.base` is a validated, mapped BCM2712 SDHCI MMIO block.
        unsafe { core::ptr::write_volatile(ptr, val) };
    }

    fn wait_int(&self, mask: u32) -> Result<(), BlockError> {
        for _ in 0..POLL_LIMIT {
            let status = self.read32(SDHCI_INT_STATUS);
            if has_int_error(status) {
                self.write32(SDHCI_INT_STATUS, status);
                return Err(BlockError::ReadError);
            }
            if (status & mask) != 0 {
                self.write32(SDHCI_INT_STATUS, mask);
                return Ok(());
            }
        }
        Err(BlockError::Timeout)
    }

    fn wait_inhibit(&self, mask: u32) -> Result<(), BlockError> {
        for _ in 0..POLL_LIMIT {
            if (self.read32(SDHCI_PRESENT_STATE) & mask) == 0 {
                return Ok(());
            }
        }
        Err(BlockError::Timeout)
    }

    fn issue_cmd(&self, cmd: u8, arg: u32, flags: u16) -> Result<u32, BlockError> {
        let inhibit = if (flags & CMD_DATA) != 0 {
            STATE_CMD_INHIBIT | STATE_DAT_INHIBIT
        } else {
            STATE_CMD_INHIBIT
        };
        self.wait_inhibit(inhibit)?;
        self.write32(SDHCI_ARGUMENT, arg);
        self.write16(SDHCI_COMMAND, encode_command(cmd, flags));
        self.wait_int(INT_CMD_COMPLETE)?;
        Ok(self.read32(SDHCI_RESPONSE0))
    }

    /// Perform SDHCI controller reset and standard SD card identification sequence.
    pub fn init_card(&mut self) -> Result<u16, BlockError> {
        if self.base == 0 {
            return Err(BlockError::NoMedia);
        }
        let rst_ptr = (self.base as usize + SDHCI_SOFTWARE_RESET) as *mut u8;
        let pwr_ptr = (self.base as usize + SDHCI_POWER_CONTROL) as *mut u8;
        // SAFETY: `self.base` is a validated, mapped BCM2712 SDHCI MMIO block.
        unsafe {
            core::ptr::write_volatile(rst_ptr, RESET_ALL);
            core::ptr::write_volatile(pwr_ptr, 0x0f);
        }
        self.write16(SDHCI_CLOCK_CONTROL, 0x0005);
        self.write32(SDHCI_INT_ENABLE, 0xffff_ffff);
        self.issue_cmd(0, 0, CMD_RESP_NONE)?;
        let _ = self.issue_cmd(8, 0x01aa, CMD_RESP_SHORT | CMD_CRC | CMD_INDEX)?;
        let mut ocr = 0u32;
        for _ in 0..1000 {
            self.issue_cmd(55, 0, CMD_RESP_SHORT | CMD_CRC | CMD_INDEX)?;
            ocr = self.issue_cmd(41, 0x40ff_8000, CMD_RESP_SHORT)?;
            if is_ocr_ready(ocr) {
                break;
            }
        }
        if !is_ocr_ready(ocr) {
            return Err(BlockError::Timeout);
        }
        self.high_capacity = is_ocr_high_capacity(ocr);
        let _ = self.issue_cmd(2, 0, CMD_RESP_LONG | CMD_CRC)?;
        let rca = decode_r6_rca(self.issue_cmd(3, 0, CMD_RESP_SHORT | CMD_CRC | CMD_INDEX)?);
        let _ = self.issue_cmd(
            7,
            (rca as u32) << 16,
            CMD_RESP_SHORT_BUSY | CMD_CRC | CMD_INDEX,
        )?;
        let _ = self.issue_cmd(16, SECTOR_SIZE as u32, CMD_RESP_SHORT | CMD_CRC | CMD_INDEX)?;
        Ok(rca)
    }

    fn issue_block_cmd(&self, cmd: u8, arg: u32, is_read: bool) -> Result<(), BlockError> {
        self.wait_inhibit(STATE_CMD_INHIBIT | STATE_DAT_INHIBIT)?;
        let addr = if self.high_capacity {
            arg
        } else {
            arg.wrapping_mul(SECTOR_SIZE as u32)
        };
        let mode = if is_read { TRNS_READ } else { 0 };
        self.write32(SDHCI_ARGUMENT, addr);
        self.write16(SDHCI_TRANSFER_MODE, mode);
        let flags = CMD_RESP_SHORT | CMD_CRC | CMD_INDEX | CMD_DATA;
        self.write16(SDHCI_COMMAND, encode_command(cmd, flags));
        self.wait_int(INT_CMD_COMPLETE)
    }
}

impl BlockDevice for Bcm2712Sdhci {
    fn read_block(&self, block: u64, buf: &mut [u8; SECTOR_SIZE]) -> Result<(), BlockError> {
        if self.base == 0 || (self.total_blocks > 0 && block >= self.total_blocks) {
            return Err(BlockError::InvalidBlock);
        }
        self.issue_block_cmd(17, block as u32, true)?;
        self.wait_int(INT_BUFFER_READ_READY)?;
        for chunk in buf.chunks_exact_mut(4) {
            let word = self.read32(SDHCI_BUFFER).to_le_bytes();
            chunk.copy_from_slice(&word);
        }
        self.wait_int(INT_XFER_COMPLETE)
    }

    fn write_block(&self, block: u64, buf: &[u8; SECTOR_SIZE]) -> Result<(), BlockError> {
        if self.base == 0 || (self.total_blocks > 0 && block >= self.total_blocks) {
            return Err(BlockError::InvalidBlock);
        }
        self.issue_block_cmd(24, block as u32, false)?;
        self.wait_int(INT_BUFFER_WRITE_READY)?;
        for chunk in buf.chunks_exact(4) {
            let word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            self.write32(SDHCI_BUFFER, word);
        }
        self.wait_int(INT_XFER_COMPLETE)
    }

    fn block_size(&self) -> usize {
        SECTOR_SIZE
    }

    fn total_blocks(&self) -> u64 {
        self.total_blocks
    }

    fn name(&self) -> &str {
        "sdhci0"
    }

    fn device_type(&self) -> &str {
        "sdhci"
    }

    fn flush(&self) -> Result<(), BlockError> {
        if self.base == 0 {
            return Err(BlockError::NoMedia);
        }
        #[cfg(target_arch = "aarch64")]
        // SAFETY: Data synchronization barrier has no memory preconditions.
        unsafe {
            core::arch::asm!("dsb sy", options(nostack, preserves_flags));
        }
        self.wait_inhibit(STATE_DAT_INHIBIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_sdhci_command_word() {
        let cmd17 = encode_command(17, CMD_RESP_SHORT | CMD_CRC | CMD_INDEX | CMD_DATA);
        assert_eq!(cmd17 >> 8, 17);
        assert_eq!(cmd17 & 0xff, 0x3a);
    }

    #[test]
    fn decodes_r6_rca_and_ocr_flags() {
        assert_eq!(decode_r6_rca(0xaaaa_0000), 0xaaaa);
        assert!(is_ocr_ready(0xc0ff_8000));
        assert!(is_ocr_high_capacity(0xc0ff_8000));
        assert!(!is_ocr_ready(0x40ff_8000));
    }

    #[test]
    fn detects_interrupt_error_bit() {
        assert!(has_int_error(INT_ERROR | INT_CMD_COMPLETE));
        assert!(!has_int_error(INT_CMD_COMPLETE));
    }
}
