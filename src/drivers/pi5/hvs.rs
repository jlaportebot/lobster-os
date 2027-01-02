//! BCM2712 VC4/HVS `SCALER6` + HDMI display driver.
//!
//! Register layout and 9-word display-list encoding match
//! `hw/display/bcm2712_hvs.c` in the faithful Pi 5 QEMU model.

/// Device tree compatible strings.
pub const COMPAT_HVS: &str = "brcm,bcm2712-hvs";
pub const COMPAT_HDMI0: &str = "brcm,bcm2712-hdmi0";
pub const COMPAT_IOMMU: &str = "brcm,bcm2712-iommu";

/// HVS channel 0 register offsets.
pub const SCALER6_DISP0_BASE: usize = 0x0030;
pub const SCALER6_DISP0_CTRL0: usize = SCALER6_DISP0_BASE;
pub const SCALER6_DISP0_LPTRS: usize = SCALER6_DISP0_BASE + 0x000c;
pub const SCALER6_DISP0_CTRL0_ENB: u32 = 1 << 31;
/// Display-list RAM offset inside the HVS MMIO window.
pub const SCALER6_DLIST_OFFSET: usize = 0x4000;

/// Display-list control word bits.
pub const SCALER6_CTL0_END: u32 = 1 << 31;
pub const SCALER6_CTL0_VALID: u32 = 1 << 30;
pub const SCALER6_CTL0_UNITY: u32 = 1 << 15;
pub const SCALER6_CTL0_ORDERRGBA_SHIFT: u32 = 13;
pub const SCALER6_CTL2_ALPHA_MODE_SHIFT: u32 = 30;
pub const SCALER6_ALPHA_MODE_FIXED: u32 = 1;
pub const SCALER6_POS3_DEFAULT: u32 = 0xc0c0_c0c0;

/// Pixel order codes for `HVS_FMT_RGBA8888`.
pub const SCALER6_ORDER_RGBA: u32 = 0;
pub const SCALER6_ORDER_BGRA: u32 = 1;
pub const SCALER6_ORDER_ARGB: u32 = 2;
pub const SCALER6_ORDER_ABGR: u32 = 3;

/// Number of 32-bit words in a single-plane unity display list plus END word.
pub const DLIST_WORDS: usize = 9;

/// Supported BCM2712 HVS plane pixel formats (matches `bcm2712_hvs.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum HvsFormat {
    Rgb565 = 4,
    Rgba8888 = 7,
    Bgra8888 = 8,
    Abgr8888 = 9,
    Argb8888 = 10,
    Xrgb8888 = 11,
}

impl HvsFormat {
    /// Bytes per pixel for this format.
    #[must_use]
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Rgb565 => 2,
            Self::Rgba8888 | Self::Bgra8888 | Self::Abgr8888 | Self::Argb8888 | Self::Xrgb8888 => 4,
        }
    }
}

/// Configuration for a single full-screen HVS display-list plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HvsPlane {
    pub phys_addr: u64,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub format: HvsFormat,
    pub order_rgba: u32,
}

/// Builds the 9-word VC6 `SCALER6` display list for `plane`.
#[must_use]
pub const fn build_dlist(plane: HvsPlane) -> [u32; DLIST_WORDS] {
    let ctl0 = SCALER6_CTL0_VALID
        | SCALER6_CTL0_UNITY
        | ((plane.order_rgba & 0x3) << SCALER6_CTL0_ORDERRGBA_SHIFT)
        | (plane.format as u32);
    let pos0 = 0;
    let ctl2 = SCALER6_ALPHA_MODE_FIXED << SCALER6_CTL2_ALPHA_MODE_SHIFT;
    let pos2 = (plane.width & 0x1fff) | ((plane.height & 0x1fff) << 16);
    let pos3 = SCALER6_POS3_DEFAULT;
    let ptr0 = (plane.phys_addr & 0xffff_ffff) as u32;
    let ptr1 = ((plane.phys_addr >> 32) & 0xff) as u32;
    let pitch = plane.pitch;
    [
        ctl0,
        pos0,
        ctl2,
        pos2,
        pos3,
        ptr0,
        ptr1,
        pitch,
        SCALER6_CTL0_END,
    ]
}

/// Encodes `SCALER6_DISP0_CTRL0` with `ENB`, `FWIDTH`, and `LINES`.
#[must_use]
pub const fn encode_disp0_ctrl0(width: u32, height: u32) -> u32 {
    SCALER6_DISP0_CTRL0_ENB | ((width & 0x1fff) << 16) | (height & 0x1fff)
}

/// Discovers the `brcm,bcm2712-hvs` MMIO base from FDT.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn discover_hvs_base(fdt: &crate::dtb::Fdt<'_>) -> Option<u64> {
    crate::platform::match_compatible(fdt, COMPAT_HVS)?
        .first_reg()
        .map(|r| r.base)
}

/// Discovers the `brcm,bcm2712-hdmi0` MMIO base from FDT.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn discover_hdmi0_base(fdt: &crate::dtb::Fdt<'_>) -> Option<u64> {
    crate::platform::match_compatible(fdt, COMPAT_HDMI0)?
        .first_reg()
        .map(|r| r.base)
}

/// Discovers the `brcm,bcm2712-iommu` MMIO base from FDT.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn discover_iommu_base(fdt: &crate::dtb::Fdt<'_>) -> Option<u64> {
    crate::platform::match_compatible(fdt, COMPAT_IOMMU)?
        .first_reg()
        .map(|r| r.base)
}

/// Programs HVS channel 0 if `brcm,bcm2712-hvs` was discovered at boot.
/// Returns `true` if the HVS plane was programmed, `false` on compat boards.
#[cfg(target_arch = "aarch64")]
pub fn try_program_fb(phys_addr: u64, width: u32, height: u32, pitch: u32) -> bool {
    let Some(hvs_base) = super::devices().hvs_base else {
        return false;
    };
    let plane = HvsPlane {
        phys_addr,
        width,
        height,
        pitch,
        format: HvsFormat::Xrgb8888,
        order_rgba: SCALER6_ORDER_ARGB,
    };
    // SAFETY: `hvs_base` was validated from FDT for `brcm,bcm2712-hvs`.
    unsafe { program_plane(hvs_base, plane) };
    true
}

/// Programs HVS channel 0 with a single unity display-list plane.
///
/// # Safety
/// `hvs_base` must be a valid, mapped BCM2712 HVS MMIO base address.
#[cfg(target_arch = "aarch64")]
pub unsafe fn program_plane(hvs_base: u64, plane: HvsPlane) {
    let dlist = build_dlist(plane);
    let dlist_base = (hvs_base as usize + SCALER6_DLIST_OFFSET) as *mut u32;
    for (i, &word) in dlist.iter().enumerate() {
        // SAFETY: Caller guarantees `hvs_base + SCALER6_DLIST_OFFSET` is writable MMIO.
        unsafe { core::ptr::write_volatile(dlist_base.add(i), word) };
    }
    let lptrs = (hvs_base as usize + SCALER6_DISP0_LPTRS) as *mut u32;
    let ctrl0 = (hvs_base as usize + SCALER6_DISP0_CTRL0) as *mut u32;
    // SAFETY: Order dlist writes before publishing list pointer and enabling channel.
    unsafe {
        core::arch::asm!("dsb sy", options(nostack, preserves_flags));
        core::ptr::write_volatile(lptrs, 0);
        core::ptr::write_volatile(ctrl0, encode_disp0_ctrl0(plane.width, plane.height));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_1024x768_xrgb8888_dlist() {
        let plane = HvsPlane {
            phys_addr: 0x0001_2345_6000,
            width: 1024,
            height: 768,
            pitch: 1024 * 4,
            format: HvsFormat::Xrgb8888,
            order_rgba: SCALER6_ORDER_ARGB,
        };
        let dl = build_dlist(plane);
        assert_ne!(dl[0] & SCALER6_CTL0_VALID, 0);
        assert_ne!(dl[0] & SCALER6_CTL0_UNITY, 0);
        assert_eq!(dl[0] & 0x1f, 11); // HVS_FMT_XRGB8888
        assert_eq!(dl[0] & 0x1f, HvsFormat::Xrgb8888 as u32);
        assert_eq!(
            (dl[0] >> SCALER6_CTL0_ORDERRGBA_SHIFT) & 0x3,
            SCALER6_ORDER_ARGB
        );
        assert_eq!(
            (dl[2] >> SCALER6_CTL2_ALPHA_MODE_SHIFT) & 0x3,
            SCALER6_ALPHA_MODE_FIXED
        );
        assert_eq!(dl[3], 1024 | (768 << 16));
        assert_eq!(dl[4], SCALER6_POS3_DEFAULT);
        assert_eq!(dl[5], 0x2345_6000);
        assert_eq!(dl[6], 0x01);
        assert_eq!(dl[7], 4096);
        assert_eq!(dl[8], SCALER6_CTL0_END);
    }

    #[test]
    fn encodes_1920x1080_rgb565_and_disp0_ctrl0() {
        let plane = HvsPlane {
            phys_addr: 0x3e00_0000,
            width: 1920,
            height: 1080,
            pitch: 1920 * 2,
            format: HvsFormat::Rgb565,
            order_rgba: SCALER6_ORDER_RGBA,
        };
        let dl = build_dlist(plane);
        assert_eq!(dl[0] & 0x1f, 4); // HVS_FMT_RGB565
        assert_eq!(dl[0] & 0x1f, HvsFormat::Rgb565 as u32);
        assert_eq!(dl[7], 3840);
        let ctrl0 = encode_disp0_ctrl0(1920, 1080);
        assert_ne!(ctrl0 & SCALER6_DISP0_CTRL0_ENB, 0);
        assert_eq!((ctrl0 >> 16) & 0x1fff, 1920);
        assert_eq!(ctrl0 & 0x1fff, 1080);
    }
}
