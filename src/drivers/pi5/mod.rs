//! Real Raspberry Pi 5 (BCM2712 + RP1) hardware drivers.
//!
//! Each driver binds from Flattened Device Tree `compatible` strings via
//! [`crate::platform::match_compatible`] and cleanly no-ops on legacy QEMU
//! `raspi5b` compatibility machines that lack the corresponding hardware.

use crate::sync::spinlock::Spinlock;

pub mod audio;
pub mod edid;
pub mod gem;
pub mod hvs;
pub mod mip;
pub mod pcie;
pub mod rp1;
pub mod rtc;
pub mod sdhci;
pub mod thermal;
pub mod xhci;

/// Summary of Raspberry Pi 5 hardware blocks discovered at boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pi5Devices {
    pub pcie_base: Option<u64>,
    pub mip_base: Option<u64>,
    pub rp1_bars: Option<rp1::Rp1Bars>,
    pub sdhci_base: Option<u64>,
    pub avs_tmon_base: Option<u64>,
    pub rtc_unix_secs: Option<u32>,
    pub hvs_base: Option<u64>,
    pub hdmi0_base: Option<u64>,
    pub iommu_base: Option<u64>,
    pub xhci0_base: Option<u64>,
    pub xhci1_base: Option<u64>,
}

impl Pi5Devices {
    /// Empty device summary before FDT probing.
    pub const EMPTY: Self = Self {
        pcie_base: None,
        mip_base: None,
        rp1_bars: None,
        sdhci_base: None,
        avs_tmon_base: None,
        rtc_unix_secs: None,
        hvs_base: None,
        hdmi0_base: None,
        iommu_base: None,
        xhci0_base: None,
        xhci1_base: None,
    };
}

static PI5_DEVICES: Spinlock<Pi5Devices> = Spinlock::new(Pi5Devices::EMPTY);

/// Returns a `Copy` snapshot of the discovered Pi 5 devices.
#[must_use]
pub fn devices() -> Pi5Devices {
    *PI5_DEVICES.lock()
}

/// Reads the current BCM2712 SoC temperature in millidegrees Celsius, if bound.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn read_temp_mc() -> Option<i32> {
    let base = devices().avs_tmon_base?;
    // SAFETY: `avs_tmon_base` was validated from FDT for `brcm,bcm2712-avs-tmon`.
    unsafe { thermal::read_temp_mc(base) }
}

/// Returns the boot-time RTC Unix seconds read from mailbox, if available.
#[must_use]
pub fn boot_rtc_secs() -> Option<u32> {
    devices().rtc_unix_secs
}

/// Probe all BCM2712/RP1 device addresses from the active FDT without
/// mutating global state.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn probe_from_fdt(fdt: &crate::dtb::Fdt<'_>) -> Pi5Devices {
    let pcie_base = pcie::discover_base(fdt);
    let mip_base = mip::discover_base(fdt);
    let sdhci_base = sdhci::discover_base(fdt);
    let avs_tmon_base = thermal::discover_base(fdt);
    let hvs_base = hvs::discover_hvs_base(fdt);
    let hdmi0_base = hvs::discover_hdmi0_base(fdt);
    let iommu_base = hvs::discover_iommu_base(fdt);
    let is_compat = crate::platform::board().is_qemu_compat();
    let rp1_bars = if is_compat {
        None
    } else {
        pcie_base.and_then(rp1::probe_bars_mmio)
    };
    let xhci0_base = rp1_bars.map(|b| b.xhci0_base());
    let xhci1_base = rp1_bars.map(|b| b.xhci1_base());
    let rtc_unix_secs = if is_compat {
        None
    } else {
        rtc::read_unix_seconds()
    };
    Pi5Devices {
        pcie_base,
        mip_base,
        rp1_bars,
        sdhci_base,
        avs_tmon_base,
        rtc_unix_secs,
        hvs_base,
        hdmi0_base,
        iommu_base,
        xhci0_base,
        xhci1_base,
    }
}

/// Discover and store Pi 5 hardware devices from the active FDT and log them.
#[cfg(target_arch = "aarch64")]
pub fn init_from_fdt(fdt: &crate::dtb::Fdt<'_>) {
    if crate::platform::board().is_qemu_compat() {
        return;
    }
    let devs = probe_from_fdt(fdt);
    if let Some(mip_base) = devs.mip_base {
        mip::set_base(mip_base);
    }
    *PI5_DEVICES.lock() = devs;
    crate::println!(
        "[pi5] pcie={:?} mip={:?} rp1={:?} sdhci={:?} tmon={:?} rtc={:?}",
        devs.pcie_base,
        devs.mip_base,
        devs.rp1_bars.map(|b| b.bar1),
        devs.sdhci_base,
        devs.avs_tmon_base,
        devs.rtc_unix_secs,
    );
}
