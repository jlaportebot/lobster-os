//! RP1 southbridge enumeration and BAR1 peripheral map (`1de4:0001`).
//!
//! Offsets match `hw/misc/rp1.c` in our faithful BCM2712+RP1 QEMU fork and
//! the real Raspberry Pi 5 RP1 C0 silicon.

use super::pcie;

/// Raspberry Pi PCI vendor ID.
pub const RP1_VENDOR_ID: u16 = 0x1de4;
/// RP1 C0 PCI device ID.
pub const RP1_DEVICE_ID: u16 = 0x0001;

/// Peripheral offsets within RP1 BAR1 (4 MiB window).
pub const RP1_SYSINFO_OFF: u64 = 0x00_0000;
pub const RP1_UART_OFF: u64 = 0x03_0000;
pub const RP1_GPIO_OFF: u64 = 0x0d_0000;
pub const RP1_ETH_OFF: u64 = 0x10_0000;
pub const RP1_PCIE_APBS_OFF: u64 = 0x10_8000;
pub const RP1_XHCI0_OFF: u64 = 0x20_0000;
pub const RP1_XHCI1_OFF: u64 = 0x30_0000;

/// RP1 `PCIE_APBS` MSI-X configuration register base and bits.
pub const MSIX_CFG0_OFF: u64 = 0x008;
pub const MSIX_CFG_ENABLE: u32 = 1 << 0;
pub const MSIX_CFG_IACK: u32 = 1 << 2;
pub const MSIX_CFG_IACK_EN: u32 = 1 << 3;

/// Captured RP1 BAR bases and derived sub-peripheral addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rp1Bars {
    pub bar0: u64,
    pub bar1: u64,
}

impl Rp1Bars {
    /// Constructs an [`Rp1Bars`] descriptor from BAR0 and BAR1 bases.
    #[must_use]
    pub const fn new(bar0: u64, bar1: u64) -> Self {
        Self { bar0, bar1 }
    }

    /// UART0 base address inside BAR1.
    #[must_use]
    pub const fn uart_base(&self) -> u64 {
        self.bar1 + RP1_UART_OFF
    }

    /// GPIO base address inside BAR1.
    #[must_use]
    pub const fn gpio_base(&self) -> u64 {
        self.bar1 + RP1_GPIO_OFF
    }

    /// Cadence GEM Gigabit Ethernet base address inside BAR1.
    #[must_use]
    pub const fn gem_base(&self) -> u64 {
        self.bar1 + RP1_ETH_OFF
    }

    /// `PCIE_APBS` MSI-X routing block base address inside BAR1.
    #[must_use]
    pub const fn apbs_base(&self) -> u64 {
        self.bar1 + RP1_PCIE_APBS_OFF
    }

    /// xHCI0 USB host controller base address inside BAR1.
    #[must_use]
    pub const fn xhci0_base(&self) -> u64 {
        self.bar1 + RP1_XHCI0_OFF
    }

    /// xHCI1 USB host controller base address inside BAR1.
    #[must_use]
    pub const fn xhci1_base(&self) -> u64 {
        self.bar1 + RP1_XHCI1_OFF
    }

    /// Offset of `MSIX_CFG[n]` inside BAR1.
    #[must_use]
    pub const fn msix_cfg_addr(&self, vector: u32) -> u64 {
        self.apbs_base() + MSIX_CFG0_OFF + (vector as u64) * 4
    }
}

/// Returns true if `(vendor, device)` matches RP1 C0.
#[must_use]
pub const fn is_rp1_id(vendor: u16, device: u16) -> bool {
    vendor == RP1_VENDOR_ID && device == RP1_DEVICE_ID
}

/// Probe bus 1, device 0, function 0 on BCM2712 PCIe for RP1 and return BARs.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn probe_bars_mmio(pcie_base: u64) -> Option<Rp1Bars> {
    // SAFETY: `pcie_base` comes from validated FDT discovery for BCM2712 PCIe.
    let id = unsafe { pcie::cfg_read_u32(pcie_base, 1, 0, 0, pcie::PCI_VENDOR_ID) };
    let (vendor, device) = pcie::decode_vendor_device(id);
    if !is_rp1_id(vendor, device) {
        return None;
    }
    // SAFETY: Endpoint is present and responds to config space reads.
    let bar0_lo = unsafe { pcie::cfg_read_u32(pcie_base, 1, 0, 0, pcie::PCI_BAR0) };
    // SAFETY: Reading BAR1 low word from RP1 config space.
    let bar1_lo = unsafe { pcie::cfg_read_u32(pcie_base, 1, 0, 0, pcie::PCI_BAR1) };
    // SAFETY: Reading BAR2 low word (high word of 64-bit BAR1 if applicable).
    let bar2 = unsafe { pcie::cfg_read_u32(pcie_base, 1, 0, 0, pcie::PCI_BAR2) };
    // SAFETY: Enable Memory Space and Bus Master on RP1.
    unsafe { pcie::enable_endpoint(pcie_base, 1, 0, 0) };
    let bar0 = pcie::decode_bar_base(bar0_lo, 0);
    let bar1 = pcie::decode_bar_base(bar1_lo, bar2);
    Some(Rp1Bars::new(bar0, bar1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_rp1_pci_id() {
        assert!(is_rp1_id(0x1de4, 0x0001));
        assert!(!is_rp1_id(0x14e4, 0x2712));
        assert!(!is_rp1_id(0xffff, 0xffff));
    }

    #[test]
    fn computes_bar1_peripheral_offsets() {
        let bars = Rp1Bars::new(0x1f_0000_0000, 0x1f_0040_0000);
        assert_eq!(bars.uart_base(), 0x1f_0043_0000);
        assert_eq!(bars.gpio_base(), 0x1f_004d_0000);
        assert_eq!(bars.gem_base(), 0x1f_0050_0000);
        assert_eq!(bars.xhci0_base(), 0x1f_0060_0000);
        assert_eq!(bars.xhci1_base(), 0x1f_0070_0000);
        assert_eq!(bars.msix_cfg_addr(6), 0x1f_0050_8020);
    }
}
