//! zlib (RFC 1950) and raw DEFLATE (RFC 1951) decompression.

use super::ImageError;
use alloc::vec::Vec;

/// Decompresses a zlib stream (2-byte header, DEFLATE data, Adler-32 trailer).
///
/// `size_hint` is the expected output size (used to reserve capacity; output may differ).
///
/// # Errors
/// [`ImageError::Corrupt`] / [`ImageError::Truncated`] on malformed input.
pub fn zlib_decompress(data: &[u8], size_hint: usize) -> Result<Vec<u8>, ImageError> {
    let _ = (data, size_hint);
    Err(ImageError::Unsupported("inflate not implemented yet"))
}

/// Decompresses raw DEFLATE data (no zlib header or trailer).
///
/// # Errors
/// [`ImageError::Corrupt`] / [`ImageError::Truncated`] on malformed input.
pub fn inflate(data: &[u8], size_hint: usize) -> Result<Vec<u8>, ImageError> {
    let _ = (data, size_hint);
    Err(ImageError::Unsupported("inflate not implemented yet"))
}
