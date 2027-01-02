//! BCM2712 PCIe root complex driver (`brcm,bcm2712-pcie`).
//!
//! Provides pure config-space index/BAR/window math (host-testable) plus
//! volatile MMIO helpers for probing endpoints below the root port via
//! `EXT_CFG_INDEX` (`0x9000`) and `EXT_CFG_DATA` (`0x8000`).

use crate::sync::spinlock::Spinlock;

/// Device tree compatible string for the BCM2712 PCIe root complex.
pub const COMPAT_BCM2712_PCIE: &str = "brcm,bcm2712-pcie";

/// Extended configuration space data register offset.
pub const EXT_CFG_DATA: usize = 0x8000;
/// Extended configuration space index register offset.
pub const EXT_CFG_INDEX: usize = 0x9000;

/// Miscellaneous PCIe control and status registers.
pub const MISC_MEM_WIN0_LO: usize = 0x400c;
pub const MISC_PCIE_CTRL: usize = 0x4064;
pub const MISC_PCIE_STATUS: usize = 0x4068;
pub const MISC_MEM_WIN0_BASE_LIMIT: usize = 0x4070;
pub const MISC_MEM_WIN0_BASE_HI: usize = 0x4080;
pub const MISC_MEM_WIN0_LIMIT_HI: usize = 0x4084;

/// `MISC_PCIE_CTRL` bit releasing fundamental reset.
pub const PCIE_CTRL_PERSTB: u32 = 1 << 2;
/// `MISC_PCIE_STATUS` bit indicating the physical link is up.
pub const PCIE_STATUS_PHYLINKUP: u32 = 1 << 4;
/// `MISC_PCIE_STATUS` bit indicating the data link layer is active.
pub const PCIE_STATUS_DL_ACTIVE: u32 = 1 << 5;

/// Standard PCI config-space register offsets.
pub const PCI_VENDOR_ID: u16 = 0x00;
pub const PCI_DEVICE_ID: u16 = 0x02;
pub const PCI_COMMAND: u16 = 0x04;
pub const PCI_BAR0: u16 = 0x10;
pub const PCI_BAR1: u16 = 0x14;
pub const PCI_BAR2: u16 = 0x18;

/// PCI Command register bits.
pub const PCI_CMD_MEMORY_SPACE: u16 = 1 << 1;
pub const PCI_CMD_BUS_MASTER: u16 = 1 << 2;

/// Value returned when no PCI function responds.
pub const PCI_INVALID_ID: u16 = 0xffff;

/// Encodes a `(bus, device, function)` tuple into `EXT_CFG_INDEX`.
#[must_use]
pub const fn ext_cfg_index(bus: u8, dev: u8, func: u8) -> u32 {
    ((bus as u32) << 20) | (((dev & 0x1f) as u32) << 15) | (((func & 0x07) as u32) << 12)
}

/// Decodes vendor and device IDs from the first 32-bit PCI config word.
#[must_use]
pub const fn decode_vendor_device(word: u32) -> (u16, u16) {
    ((word & 0xffff) as u16, (word >> 16) as u16)
}

/// Returns true if a BAR encodes a 64-bit memory region.
#[must_use]
pub const fn bar_is_64bit(bar_lo: u32) -> bool {
    (bar_lo & 0x01) == 0 && ((bar_lo >> 1) & 0x03) == 0x02
}

/// Combines low and optional high BAR words into a masked base address.
#[must_use]
pub const fn decode_bar_base(bar_lo: u32, bar_hi: u32) -> u64 {
    let lo = (bar_lo & !0x0f) as u64;
    if bar_is_64bit(bar_lo) {
        lo | ((bar_hi as u64) << 32)
    } else {
        lo
    }
}

/// Computes `MISC_MEM_WIN0_BASE_LIMIT` encoding from MiB-aligned addresses.
#[must_use]
pub const fn encode_outbound_base_limit(cpu_base: u64, size: u64) -> (u32, u32, u32) {
    let first_mib = cpu_base >> 20;
    let last_mib = (cpu_base + size.saturating_sub(1)) >> 20;
    let base_limit = (((first_mib & 0x0fff) as u32) << 4) | (((last_mib & 0x0fff) as u32) << 20);
    let base_hi = ((first_mib >> 12) & 0xff) as u32;
    let limit_hi = ((last_mib >> 12) & 0xff) as u32;
    (base_limit, base_hi, limit_hi)
}

/// Returns true if the controller reports an active PCIe link.
#[must_use]
pub const fn is_link_up(status: u32) -> bool {
    (status & PCIE_STATUS_PHYLINKUP) != 0 && (status & PCIE_STATUS_DL_ACTIVE) != 0
}

/// Discover the BCM2712 PCIe root complex base address from FDT.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn discover_base(fdt: &crate::dtb::Fdt<'_>) -> Option<u64> {
    crate::platform::match_compatible(fdt, COMPAT_BCM2712_PCIE)?
        .first_reg()
        .map(|r| r.base)
}

#[cfg(target_arch = "aarch64")]
static CFG_LOCK: Spinlock<()> = Spinlock::new(());

/// Read a 32-bit word from an endpoint's extended configuration space.
///
/// # Safety
/// `pcie_base` must be a valid, mapped BCM2712 PCIe MMIO base address and
/// `offset` must be 4-byte aligned and within the 4 KiB config window.
#[cfg(target_arch = "aarch64")]
pub unsafe fn cfg_read_u32(pcie_base: u64, bus: u8, dev: u8, func: u8, offset: u16) -> u32 {
    let _guard = CFG_LOCK.lock();
    let idx_ptr = (pcie_base as usize + EXT_CFG_INDEX) as *mut u32;
    let data_ptr = (pcie_base as usize + EXT_CFG_DATA + (offset as usize & 0x0ffc)) as *const u32;
    // SAFETY: Caller guarantees `pcie_base` is a mapped BCM2712 PCIe MMIO block.
    unsafe {
        core::ptr::write_volatile(idx_ptr, ext_cfg_index(bus, dev, func));
        core::ptr::read_volatile(data_ptr)
    }
}

/// Write a 32-bit word to an endpoint's extended configuration space.
///
/// # Safety
/// `pcie_base` must be a valid, mapped BCM2712 PCIe MMIO base address and
/// `offset` must be 4-byte aligned and within the 4 KiB config window.
#[cfg(target_arch = "aarch64")]
pub unsafe fn cfg_write_u32(pcie_base: u64, bus: u8, dev: u8, func: u8, offset: u16, value: u32) {
    let _guard = CFG_LOCK.lock();
    let idx_ptr = (pcie_base as usize + EXT_CFG_INDEX) as *mut u32;
    let data_ptr = (pcie_base as usize + EXT_CFG_DATA + (offset as usize & 0x0ffc)) as *mut u32;
    // SAFETY: Caller guarantees `pcie_base` is a mapped BCM2712 PCIe MMIO block.
    unsafe {
        core::ptr::write_volatile(idx_ptr, ext_cfg_index(bus, dev, func));
        core::ptr::write_volatile(data_ptr, value);
    }
}

/// Enable Memory Space and Bus Master on the given PCI endpoint.
///
/// # Safety
/// `pcie_base` must be a valid, mapped BCM2712 PCIe MMIO base address.
#[cfg(target_arch = "aarch64")]
pub unsafe fn enable_endpoint(pcie_base: u64, bus: u8, dev: u8, func: u8) {
    // SAFETY: Caller guarantees valid mapped `pcie_base`.
    let cmd = unsafe { cfg_read_u32(pcie_base, bus, dev, func, PCI_COMMAND) };
    let new_cmd = cmd | (PCI_CMD_MEMORY_SPACE as u32) | (PCI_CMD_BUS_MASTER as u32);
    // SAFETY: Caller guarantees valid mapped `pcie_base`.
    unsafe { cfg_write_u32(pcie_base, bus, dev, func, PCI_COMMAND, new_cmd) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_ext_cfg_index_bdf() {
        assert_eq!(ext_cfg_index(0, 0, 0), 0);
        assert_eq!(ext_cfg_index(1, 0, 0), 0x0010_0000);
        assert_eq!(ext_cfg_index(1, 2, 3), 0x0010_0000 | (2 << 15) | (3 << 12));
    }

    #[test]
    fn decodes_vendor_and_device_ids() {
        let (vendor, device) = decode_vendor_device(0x0001_1de4);
        assert_eq!(vendor, 0x1de4);
        assert_eq!(device, 0x0001);
    }

    #[test]
    fn decodes_32bit_and_64bit_bars() {
        assert!(!bar_is_64bit(0x1c00_0000_u32));
        assert_eq!(decode_bar_base(0x1c00_0004, 0x1f), 0x1f_1c00_0000);
        assert!(bar_is_64bit(0x1c00_0004));
        assert_eq!(decode_bar_base(0x1c00_0000, 0xff), 0x1c00_0000);
    }

    #[test]
    fn encodes_outbound_window_mib_range() {
        let (bl, bh, lh) = encode_outbound_base_limit(0x1f_0000_0000, 0x0400_0000);
        assert_eq!(bh, 0x1f);
        assert_eq!(lh, 0x1f);
        assert_eq!(bl, 0x03f0_0000);
    }

    #[test]
    fn checks_link_up_bits() {
        assert!(is_link_up(PCIE_STATUS_PHYLINKUP | PCIE_STATUS_DL_ACTIVE));
        assert!(!is_link_up(PCIE_STATUS_PHYLINKUP));
        assert!(!is_link_up(0));
    }
}
