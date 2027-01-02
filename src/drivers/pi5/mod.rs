//! Real Raspberry Pi 5 (BCM2712 + RP1) hardware drivers.
//!
//! Each driver binds from Flattened Device Tree `compatible` strings via
//! [`crate::platform::match_compatible`] and cleanly no-ops on legacy QEMU
//! `raspi5b` compatibility machines that lack the corresponding hardware.

pub mod gem;
pub mod mip;
pub mod pcie;
pub mod rp1;
pub mod rtc;
pub mod sdhci;
pub mod thermal;

/// Summary of Raspberry Pi 5 hardware blocks discovered at boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pi5Devices {
    pub pcie_base: Option<u64>,
    pub mip_base: Option<u64>,
    pub rp1_bars: Option<rp1::Rp1Bars>,
    pub sdhci_base: Option<u64>,
    pub avs_tmon_base: Option<u64>,
}

impl Pi5Devices {
    /// Empty device summary before FDT probing.
    pub const EMPTY: Self = Self {
        pcie_base: None,
        mip_base: None,
        rp1_bars: None,
        sdhci_base: None,
        avs_tmon_base: None,
    };
}

/// Probe all BCM2712/RP1 device addresses from the active FDT.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn probe_from_fdt(fdt: &crate::dtb::Fdt<'_>) -> Pi5Devices {
    let pcie_base = pcie::discover_base(fdt);
    let mip_base = mip::discover_base(fdt);
    let sdhci_base = sdhci::discover_base(fdt);
    let avs_tmon_base = thermal::discover_base(fdt);
    let rp1_bars = pcie_base.and_then(|base| {
        if crate::platform::board().is_qemu_compat() {
            return None;
        }
        rp1::probe_bars_mmio(base)
    });
    Pi5Devices {
        pcie_base,
        mip_base,
        rp1_bars,
        sdhci_base,
        avs_tmon_base,
    }
}
