//! PNG decoder.

use super::{Image, ImageError};

/// The 8-byte PNG file signature.
pub const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// True when `data` starts with the PNG signature.
#[must_use]
pub fn is_png(data: &[u8]) -> bool {
    data.starts_with(&SIGNATURE)
}

/// Decodes a complete PNG file.
///
/// # Errors
/// See [`ImageError`].
pub fn decode(data: &[u8]) -> Result<Image, ImageError> {
    if !is_png(data) {
        return Err(ImageError::NotRecognised);
    }
    Err(ImageError::Unsupported("png decoder not implemented yet"))
}
