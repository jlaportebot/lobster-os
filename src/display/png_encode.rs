//! Minimal uncompressed PNG encoder for screenshots.
//!
//! Writes a valid 24-bit RGB PNG using zlib stored (uncompressed) DEFLATE
//! blocks, so no external compression crate is needed in `no_std`.

use alloc::vec;
use alloc::vec::Vec;

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const MAX_STORED_BLOCK: usize = 65_535;
const CRC32_POLY: u32 = 0xEDB8_8320;
const ADLER_MOD: u32 = 65_521;

/// Compute the IEEE 802.3 CRC-32 used by PNG chunks.
fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (CRC32_POLY & mask);
        }
    }
    !crc
}

/// Compute the Adler-32 checksum used by zlib streams.
fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % ADLER_MOD;
        b = (b + a) % ADLER_MOD;
    }
    (b << 16) | a
}

/// Append a single PNG chunk (length, type, data, CRC-32).
fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Wrap raw scanline bytes in a valid zlib stream using stored DEFLATE blocks.
fn zlib_store(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 32);
    // zlib header: CM=8 (deflate), CINFO=7 (32K window), FCHECK valid.
    out.extend_from_slice(&[0x78, 0x01]);
    let mut pos = 0;
    while pos < raw.len() || pos == 0 {
        let end = (pos + MAX_STORED_BLOCK).min(raw.len());
        let is_final = end == raw.len();
        out.push(u8::from(is_final));
        let len = (end - pos) as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(&raw[pos..end]);
        pos = end;
        if raw.is_empty() {
            break;
        }
    }
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

/// Encode an `ARGB` (`0xAARRGGBB`) pixel buffer of size `width * height` into PNG bytes.
pub fn encode_argb(width: u32, height: u32, pixels: &[u32]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width as usize * 3 + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(0); // filter type: None
        let row_start = y.saturating_mul(width as usize);
        for x in 0..width as usize {
            let px = pixels.get(row_start + x).copied().unwrap_or(0);
            raw.push(((px >> 16) & 0xFF) as u8);
            raw.push(((px >> 8) & 0xFF) as u8);
            raw.push((px & 0xFF) as u8);
        }
    }

    let mut ihdr = vec![0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 2; // color type: RGB

    let idat = zlib_store(&raw);
    let mut png = Vec::with_capacity(PNG_SIGNATURE.len() + ihdr.len() + idat.len() + 36);
    png.extend_from_slice(&PNG_SIGNATURE);
    push_chunk(&mut png, b"IHDR", &ihdr);
    push_chunk(&mut png, b"IDAT", &idat);
    push_chunk(&mut png, b"IEND", &[]);
    png
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_png_header_and_chunks() {
        let pixels = [0xFFFF_0000u32, 0xFF00_FF00, 0xFF00_00FF, 0xFFFF_FFFF];
        let png = encode_argb(2, 2, &pixels);
        assert_eq!(&png[..8], &PNG_SIGNATURE);
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }

    #[test]
    fn crc32_matches_known_vector() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
    }

    #[test]
    fn adler32_matches_known_vector() {
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn roundtrips_through_png_decoder() {
        let pixels = [0xFFFF_0000u32, 0xFF00_FF00, 0xFF00_00FF, 0xFF12_3456];
        let png = encode_argb(2, 2, &pixels);
        let decoded = crate::display::image::png::decode(&png).expect("valid PNG");
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 2);
        assert_eq!(decoded.pixels.as_slice(), &pixels);
    }
}
