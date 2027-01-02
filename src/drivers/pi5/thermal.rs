//! BCM2712 AVS thermal monitor driver (`brcm,bcm2712-avs-tmon`).
//!
//! Matches `hw/misc/bcm2712_avs.c`: reads `TEMP_STATUS` at offset `0x200`,
//! checks validity bits `(1 << 16) | (1 << 10)`, and converts the raw 10-bit
//! ADC code to millidegrees Celsius.

/// Device tree compatible string for the BCM2712 AVS thermal monitor.
pub const COMPAT_AVS_TMON: &str = "brcm,bcm2712-avs-tmon";

/// Temperature status register offset.
pub const A_TEMP_STATUS: usize = 0x200;
/// Validity bits set by hardware when `TEMP_STATUS` holds a fresh reading.
pub const TEMP_STATUS_VALID: u32 = (1 << 16) | (1 << 10);
/// Mask for the 10-bit raw temperature code.
pub const TEMP_STATUS_CODE_MASK: u32 = 0x3ff;

/// Conversion coefficients: `T_mC = 450_000 - 550 * raw`.
pub const TEMP_OFFSET_MC: i32 = 450_000;
pub const TEMP_SLOPE_MC: i32 = 550;

/// Extracts the raw temperature ADC code if the status register is valid.
#[must_use]
pub const fn decode_raw_code(status: u32) -> Option<u16> {
    if (status & TEMP_STATUS_VALID) != TEMP_STATUS_VALID {
        return None;
    }
    Some((status & TEMP_STATUS_CODE_MASK) as u16)
}

/// Converts a raw ADC code into millidegrees Celsius using the DT linear curve.
#[must_use]
pub const fn raw_to_millidegrees_c(raw: u16) -> i32 {
    TEMP_OFFSET_MC - TEMP_SLOPE_MC * (raw as i32)
}

/// Converts a `TEMP_STATUS` register value directly into millidegrees Celsius.
#[must_use]
pub const fn status_to_millidegrees_c(status: u32) -> Option<i32> {
    let Some(raw) = decode_raw_code(status) else {
        return None;
    };
    Some(raw_to_millidegrees_c(raw))
}

/// Discover the BCM2712 AVS thermal monitor base address from FDT.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub fn discover_base(fdt: &crate::dtb::Fdt<'_>) -> Option<u64> {
    crate::platform::match_compatible(fdt, COMPAT_AVS_TMON)?
        .first_reg()
        .map(|r| r.base)
}

/// Read the current SoC temperature in millidegrees Celsius from `base`.
///
/// # Safety
/// `base` must be a valid, mapped BCM2712 AVS thermal monitor MMIO base.
#[cfg(target_arch = "aarch64")]
#[must_use]
pub unsafe fn read_temp_mc(base: u64) -> Option<i32> {
    let ptr = (base as usize + A_TEMP_STATUS) as *const u32;
    // SAFETY: Caller guarantees `base` is a mapped AVS thermal monitor MMIO block.
    let status = unsafe { core::ptr::read_volatile(ptr) };
    status_to_millidegrees_c(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_qemu_reference_code_to_24_85c() {
        let status = TEMP_STATUS_VALID | 773;
        assert_eq!(decode_raw_code(status), Some(773));
        assert_eq!(status_to_millidegrees_c(status), Some(24_850));
    }

    #[test]
    fn rejects_invalid_status_register() {
        assert_eq!(decode_raw_code(773), None);
        assert_eq!(status_to_millidegrees_c(1 << 10), None);
    }
}
