//! Pure 128-byte EDID v1.x parser for BCM2712 HDMI display discovery.

/// Standard EDID base block size in bytes.
pub const EDID_LEN: usize = 128;
/// Mandatory 8-byte EDID header magic.
pub const EDID_HEADER: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];
/// Offset of the first Detailed Timing Descriptor (DTD) in an EDID block.
pub const DTD_OFFSET: usize = 54;
/// Byte length of each DTD slot.
pub const DTD_LEN: usize = 18;
/// Number of DTD slots in a base EDID block.
pub const DTD_COUNT: usize = 4;

/// Parsed preferred display timing from an EDID base block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdidTiming {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub pixel_clock_khz: u32,
}

/// Validates the 8-byte header and modulo-256 checksum of an EDID block.
#[must_use]
pub fn validate_edid(block: &[u8]) -> bool {
    if block.len() < EDID_LEN {
        return false;
    }
    if block[..8] != EDID_HEADER {
        return false;
    }
    let mut sum: u8 = 0;
    for &byte in &block[..EDID_LEN] {
        sum = sum.wrapping_add(byte);
    }
    sum == 0
}

/// Parses a single 18-byte Detailed Timing Descriptor into an [`EdidTiming`].
#[must_use]
pub fn parse_dtd(dtd: &[u8]) -> Option<EdidTiming> {
    if dtd.len() < DTD_LEN {
        return None;
    }
    let pclk_10khz = u32::from(u16::from_le_bytes([dtd[0], dtd[1]]));
    if pclk_10khz == 0 {
        return None;
    }
    let h_active = u32::from(dtd[2]) | (u32::from(dtd[4] >> 4) << 8);
    let h_blank = u32::from(dtd[3]) | (u32::from(dtd[4] & 0x0f) << 8);
    let v_active = u32::from(dtd[5]) | (u32::from(dtd[7] >> 4) << 8);
    let v_blank = u32::from(dtd[6]) | (u32::from(dtd[7] & 0x0f) << 8);
    if h_active == 0 || v_active == 0 {
        return None;
    }
    let total_pixels = (h_active + h_blank).saturating_mul(v_active + v_blank);
    let pixel_clock_hz = pclk_10khz.saturating_mul(10_000);
    let refresh_hz = pixel_clock_hz
        .saturating_add(total_pixels / 2)
        .checked_div(total_pixels)
        .unwrap_or(0);
    Some(EdidTiming {
        width: h_active,
        height: v_active,
        refresh_hz,
        pixel_clock_khz: pclk_10khz.saturating_mul(10),
    })
}

/// Extracts the preferred timing (first valid DTD) from a validated EDID block.
#[must_use]
pub fn parse_preferred_timing(block: &[u8]) -> Option<EdidTiming> {
    if !validate_edid(block) {
        return None;
    }
    for i in 0..DTD_COUNT {
        let start = DTD_OFFSET + i * DTD_LEN;
        if let Some(timing) = parse_dtd(&block[start..start + DTD_LEN]) {
            return Some(timing);
        }
    }
    None
}

/// Computes and writes the modulo-256 checksum byte at index 127.
pub fn write_checksum(block: &mut [u8; EDID_LEN]) {
    let mut sum: u8 = 0;
    for &byte in &block[..EDID_LEN - 1] {
        sum = sum.wrapping_add(byte);
    }
    block[EDID_LEN - 1] = sum.wrapping_neg();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_edid_1080p60() -> [u8; EDID_LEN] {
        let mut edid = [0u8; EDID_LEN];
        edid[..8].copy_from_slice(&EDID_HEADER);
        // 148.5 MHz = 14850 * 10 kHz
        let pclk: u16 = 14_850;
        edid[DTD_OFFSET] = (pclk & 0xff) as u8;
        edid[DTD_OFFSET + 1] = (pclk >> 8) as u8;
        // 1920 active, 280 blanking
        edid[DTD_OFFSET + 2] = (1920 & 0xff) as u8;
        edid[DTD_OFFSET + 3] = (280 & 0xff) as u8;
        edid[DTD_OFFSET + 4] = (((1920 >> 8) & 0x0f) << 4) as u8 | ((280 >> 8) & 0x0f) as u8;
        // 1080 active, 45 blanking
        edid[DTD_OFFSET + 5] = (1080 & 0xff) as u8;
        edid[DTD_OFFSET + 6] = (45 & 0xff) as u8;
        edid[DTD_OFFSET + 7] = (((1080 >> 8) & 0x0f) << 4) as u8 | ((45 >> 8) & 0x0f) as u8;
        write_checksum(&mut edid);
        edid
    }

    #[test]
    fn parses_valid_1080p60_edid() {
        let edid = sample_edid_1080p60();
        let timing = parse_preferred_timing(&edid);
        assert_eq!(
            timing,
            Some(EdidTiming {
                width: 1920,
                height: 1080,
                refresh_hz: 60,
                pixel_clock_khz: 148_500,
            })
        );
    }

    #[test]
    fn rejects_bad_checksum_and_bad_header() {
        let mut edid = sample_edid_1080p60();
        edid[127] ^= 0x01;
        assert!(!validate_edid(&edid));
        assert_eq!(parse_preferred_timing(&edid), None);

        let mut bad_hdr = sample_edid_1080p60();
        bad_hdr[0] = 0xaa;
        write_checksum(&mut bad_hdr);
        assert!(!validate_edid(&bad_hdr));
        assert_eq!(parse_preferred_timing(&bad_hdr), None);
    }
}
