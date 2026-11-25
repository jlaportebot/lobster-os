//! Image decoding (roadmap O2.6): PNG (zlib inflate) and baseline JPEG.
//!
//! Every decoder turns a complete file held in memory into an [`Image`] of
//! straight (non-premultiplied) `0xAARRGGBB` pixels, rows top to bottom. The
//! decoders never panic on malformed input: every failure is an
//! [`ImageError`].

pub mod inflate;
pub mod jpeg;
pub mod png;

use alloc::vec::Vec;

/// Largest image a decoder will allocate, in pixels (64 MiB of ARGB).
pub const MAX_PIXELS: u64 = 4096 * 4096;

/// A decoded image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Width in pixels (> 0).
    pub width: u32,
    /// Height in pixels (> 0).
    pub height: u32,
    /// `width * height` straight-alpha `0xAARRGGBB` pixels, row-major, top row first.
    pub pixels: Vec<u32>,
}

/// Why an image could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError {
    /// The data does not start with this format's signature.
    NotRecognised,
    /// The data ends before the image is complete.
    Truncated,
    /// The data is malformed (bad CRC, invalid Huffman code, bad header field, ...).
    Corrupt(&'static str),
    /// Valid data that uses a feature this decoder does not implement.
    Unsupported(&'static str),
    /// Zero-sized, or `width * height` is larger than [`MAX_PIXELS`].
    TooLarge,
}

/// Checks the dimensions every decoder accepts: both non-zero and at most [`MAX_PIXELS`] in total.
///
/// # Errors
/// [`ImageError::TooLarge`] when either side is zero or the area exceeds [`MAX_PIXELS`].
pub fn check_dimensions(width: u32, height: u32) -> Result<usize, ImageError> {
    let area = u64::from(width) * u64::from(height);
    if width == 0 || height == 0 || area > MAX_PIXELS {
        return Err(ImageError::TooLarge);
    }
    usize::try_from(area).map_err(|_| ImageError::TooLarge)
}

/// Decodes a PNG or JPEG file, chosen by its signature.
///
/// # Errors
/// [`ImageError::NotRecognised`] for any other format, otherwise the decoder's error.
pub fn decode(data: &[u8]) -> Result<Image, ImageError> {
    if png::is_png(data) {
        return png::decode(data);
    }
    if jpeg::is_jpeg(data) {
        return jpeg::decode(data);
    }
    Err(ImageError::NotRecognised)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_signature() {
        assert_eq!(decode(b"GIF89a").unwrap_err(), ImageError::NotRecognised);
    }

    #[test]
    fn rejects_zero_and_oversized_dimensions() {
        assert_eq!(check_dimensions(0, 5), Err(ImageError::TooLarge));
        assert_eq!(check_dimensions(4097, 4096), Err(ImageError::TooLarge));
        assert_eq!(check_dimensions(4096, 4096), Ok(4096 * 4096));
    }
}
