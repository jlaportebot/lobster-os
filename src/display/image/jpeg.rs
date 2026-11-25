//! Baseline JPEG (JFIF) decoder.

use super::{Image, ImageError};

/// True when `data` starts with a JPEG SOI marker followed by another marker.
#[must_use]
pub fn is_jpeg(data: &[u8]) -> bool {
    data.len() >= 3 && data[0] == 0xFF && data[1] == 0xD8 && data[2] == 0xFF
}

/// Decodes a complete baseline JPEG file.
///
/// # Errors
/// See [`ImageError`].
pub fn decode(data: &[u8]) -> Result<Image, ImageError> {
    if !is_jpeg(data) {
        return Err(ImageError::NotRecognised);
    }
    Err(ImageError::Unsupported("jpeg decoder not implemented yet"))
}
