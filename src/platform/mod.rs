//! Runtime platform discovery and DT-driven driver binding.
//!
//! Replaces compile-time `#[cfg(feature = "qemu_raspi5b")]` / `#[cfg(feature = "qemu")]`
//! hardware splits with a single [`BoardInfo`] snapshot populated from the
//! Flattened Device Tree at boot.

#[cfg(target_arch = "aarch64")]
use crate::dtb::{Fdt, NodeView, PhysReg};
use crate::sync::spinlock::Spinlock;

/// High-level platform classification inferred from FDT root `compatible` / nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformKind {
    /// Real Raspberry Pi 5 (BCM2712 + RP1) or faithful BCM2712 QEMU machine.
    Raspi5,
    /// Legacy QEMU `raspi5b` compatibility machine.
    QemuRaspi5Compat,
    /// Generic QEMU `virt` machine.
    QemuVirt,
    /// Unrecognized or uninitialized platform.
    Unknown,
}

/// Discovered board hardware addresses and capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardInfo {
    pub kind: PlatformKind,
    pub uart_base: u64,
    pub gicd_base: u64,
    pub gicc_base: u64,
    pub mailbox_base: u64,
    pub emmc_base: u64,
    pub pcie_base: u64,
    pub hvs_base: u64,
    pub has_virtio_mmio: bool,
    pub has_fw_cfg: bool,
    pub cpu_count: u32,
    pub memory_size: u64,
}

impl BoardInfo {
    /// Default fallback values matching the legacy Pi 5 layout before DTB init.
    pub const DEFAULT: Self = Self {
        kind: PlatformKind::Unknown,
        uart_base: 0x10_7D00_1000,
        gicd_base: 0x10_7FFF_9000,
        gicc_base: 0x10_7FFF_A000,
        mailbox_base: 0x10_7C01_3880,
        emmc_base: 0x10_00FF_F000,
        pcie_base: 0x10_0012_0000,
        hvs_base: 0x10_7C58_0000,
        has_virtio_mmio: false,
        has_fw_cfg: false,
        cpu_count: 1,
        memory_size: 0,
    };

    /// True on the legacy QEMU `raspi5b` compatibility machine.
    #[must_use]
    pub fn is_qemu_compat(&self) -> bool {
        matches!(self.kind, PlatformKind::QemuRaspi5Compat)
    }

    /// True on real Raspberry Pi 5 hardware or faithful BCM2712+RP1 emulation.
    #[must_use]
    pub fn is_raspi5_hw(&self) -> bool {
        matches!(self.kind, PlatformKind::Raspi5)
    }
}

static BOARD_INFO: Spinlock<BoardInfo> = Spinlock::new(BoardInfo::DEFAULT);

/// Populate the global [`BoardInfo`] from a validated [`Fdt`].
#[cfg(target_arch = "aarch64")]
pub fn init_from_fdt(fdt: &Fdt<'_>) {
    let info = discover(fdt);
    *BOARD_INFO.lock() = info;
}

/// After the MMU device window is mapped, probe the QEMU paravirtual
/// `lobster-sys` controller to distinguish the legacy QEMU `raspi5b`
/// compatibility machine from real Pi 5 hardware (both carry the same DTB).
#[cfg(target_arch = "aarch64")]
pub fn refine_with_paravirt() {
    if crate::drivers::lobster_sys::detect() {
        let mut info = BOARD_INFO.lock();
        if info.kind == PlatformKind::Raspi5 || info.kind == PlatformKind::Unknown {
            info.kind = PlatformKind::QemuRaspi5Compat;
        }
    }
}

/// Return a `Copy` snapshot of the discovered [`BoardInfo`].
#[must_use]
pub fn board() -> BoardInfo {
    *BOARD_INFO.lock()
}

/// Discover board information purely from an [`Fdt`] without mutating globals.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn discover(fdt: &Fdt<'_>) -> BoardInfo {
    let mut info = BoardInfo::DEFAULT;
    info.kind = detect_kind(fdt);
    info.cpu_count = fdt.cpu_count().max(1);
    info.memory_size = fdt.total_memory_size();
    info.has_virtio_mmio = fdt.find_compatible("virtio,mmio").is_some();
    info.has_fw_cfg = fdt.find_compatible("qemu,fw-cfg-mmio").is_some();

    if let Some(reg) = find_first_reg(fdt, &["arm,pl011"]) {
        info.uart_base = reg.base;
    }
    if let Some(gic) = fdt.find_compatible("arm,gic-400") {
        let (regs, n) = gic.reg_ranges();
        if n >= 1 {
            info.gicd_base = regs[0].base;
        }
        if n >= 2 {
            info.gicc_base = regs[1].base;
        }
    }
    if let Some(reg) = find_first_reg(fdt, &["brcm,bcm2835-mbox"]) {
        info.mailbox_base = reg.base;
    }
    if let Some(reg) = find_first_reg(fdt, &["brcm,bcm2712-sdhci", "brcm,bcm2835-sdhci"]) {
        info.emmc_base = reg.base;
    }
    if let Some(reg) = find_first_reg(fdt, &["brcm,bcm2712-pcie"]) {
        info.pcie_base = reg.base;
    }
    if let Some(reg) = find_first_reg(fdt, &["brcm,bcm2712-hvs", "brcm,bcm2711-hvs"]) {
        info.hvs_base = reg.base;
    }
    info
}

#[cfg(target_arch = "aarch64")]
fn detect_kind(fdt: &Fdt<'_>) -> PlatformKind {
    if fdt.root_compatible_matches("linux,dummy-virt") {
        return PlatformKind::QemuVirt;
    }
    if fdt.find_compatible("qemu,fw-cfg-mmio").is_some()
        && fdt.find_compatible("brcm,bcm2712-pcie").is_none()
    {
        return PlatformKind::QemuRaspi5Compat;
    }
    if fdt.root_compatible_matches("brcm,bcm2712")
        || fdt.root_compatible_matches("raspberrypi,5-model-b")
    {
        return PlatformKind::Raspi5;
    }
    if fdt.find_compatible("virtio,mmio").is_some() {
        return PlatformKind::QemuRaspi5Compat;
    }
    PlatformKind::Unknown
}

#[cfg(target_arch = "aarch64")]
fn find_first_reg(fdt: &Fdt<'_>, compatibles: &[&str]) -> Option<PhysReg> {
    for compat in compatibles {
        if let Some(node) = fdt.find_compatible(compat) {
            if let Some(reg) = node.first_reg() {
                return Some(reg);
            }
        }
    }
    None
}

/// Helper for DT-driven driver binding: find the first enabled node matching
/// `compatible`. Upcoming drivers (D1-D5, D12) bind via this entrypoint.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn match_compatible<'a>(fdt: &Fdt<'a>, compatible: &str) -> Option<NodeView<'a>> {
    fdt.find_compatible(compatible)
}
