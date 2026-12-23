//! PNG decoder.

use super::{Image, ImageError};
use crate::display::image::inflate::zlib_decompress;
use alloc::vec::Vec;

/// The 8-byte PNG file signature.
pub const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// True when `data` starts with the PNG signature.
#[must_use]
pub fn is_png(data: &[u8]) -> bool {
    data.starts_with(&SIGNATURE)
}

/// CRC-32 (PNG polynomial 0xEDB88320, init 0xFFFFFFFF, final xor 0xFFFFFFFF).
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xFFFF_FFFF
}

/// PNG chunk types.
const IHDR: u32 = u32::from_be_bytes(*b"IHDR");
const PLTE: u32 = u32::from_be_bytes(*b"PLTE");
const IDAT: u32 = u32::from_be_bytes(*b"IDAT");
const IEND: u32 = u32::from_be_bytes(*b"IEND");
const TRNS: u32 = u32::from_be_bytes(*b"tRNS");

/// Chunk kind classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChunkKind {
    Ihdr,
    Plte,
    Idat,
    Iend,
    Trns,
    Ancillary,
    UnknownCritical,
}

/// Parses a 4-byte chunk type and returns its classification.
fn classify_chunk(typ: &[u8; 4]) -> ChunkKind {
    let u = u32::from_be_bytes(*typ);
    match u {
        IHDR => ChunkKind::Ihdr,
        PLTE => ChunkKind::Plte,
        IDAT => ChunkKind::Idat,
        IEND => ChunkKind::Iend,
        TRNS => ChunkKind::Trns,
        _ => {
            // First byte uppercase = critical, lowercase = ancillary.
            if typ[0].is_ascii_uppercase() {
                ChunkKind::UnknownCritical
            } else {
                ChunkKind::Ancillary
            }
        }
    }
}

/// Represents a parsed PNG chunk.
struct Chunk {
    kind: ChunkKind,
    data: Vec<u8>,
}

/// Iterates over PNG chunks, validating CRC.
struct ChunkIter<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ChunkIter<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 8 } // Skip signature
    }
}

/// Reads a big-endian u32 at `pos`, returning `(value, pos + 4)`, or `Truncated` if
/// fewer than 4 bytes remain.
fn read_be32(data: &[u8], pos: usize) -> Result<(u32, usize), ImageError> {
    if pos + 4 > data.len() {
        return Err(ImageError::Truncated);
    }
    let v = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
    Ok((v, pos + 4))
}

/// CRC-32 over the chunk type bytes followed by the chunk data.
fn chunk_crc(typ: &[u8; 4], chunk_data: &[u8]) -> u32 {
    let mut buf = Vec::with_capacity(4 + chunk_data.len());
    buf.extend_from_slice(typ);
    buf.extend_from_slice(chunk_data);
    crc32(&buf)
}

impl<'a> Iterator for ChunkIter<'a> {
    type Item = Result<Chunk, ImageError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.data.len() {
            return None;
        }
        let len = match read_be32(self.data, self.pos) {
            Ok((v, p2)) => {
                self.pos = p2;
                v as usize
            }
            Err(e) => return Some(Err(e)),
        };
        if self.pos + 4 > self.data.len() {
            return Some(Err(ImageError::Truncated));
        }
        let typ = [
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
        ];
        self.pos += 4;
        if self.pos + len > self.data.len() {
            return Some(Err(ImageError::Truncated));
        }
        let chunk_data = &self.data[self.pos..self.pos + len];
        self.pos += len;
        let crc = match read_be32(self.data, self.pos) {
            Ok((v, p2)) => {
                self.pos = p2;
                v
            }
            Err(e) => return Some(Err(e)),
        };
        if chunk_crc(&typ, chunk_data) != crc {
            return Some(Err(ImageError::Corrupt("CRC mismatch")));
        }
        Some(Ok(Chunk {
            kind: classify_chunk(&typ),
            data: chunk_data.to_vec(),
        }))
    }
}

/// Parsed IHDR data.
struct Ihdr {
    width: u32,
    height: u32,
    depth: u8,
    colour_type: u8,
    compression: u8,
    filter: u8,
    interlace: u8,
}

impl Ihdr {
    fn parse(data: &[u8]) -> Result<Self, ImageError> {
        if data.len() != 13 {
            return Err(ImageError::Corrupt("IHDR wrong length"));
        }
        let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
        let depth = data[8];
        let colour_type = data[9];
        let compression = data[10];
        let filter = data[11];
        let interlace = data[12];
        if compression != 0 || filter != 0 || interlace > 1 {
            return Err(ImageError::Corrupt("invalid compression/filter/interlace"));
        }
        // Validate colour type / bit depth combination.
        let valid = match (colour_type, depth) {
            (0, 1 | 2 | 4 | 8 | 16) => true, // Grayscale
            (2, 8 | 16) => true,             // RGB
            (3, 1 | 2 | 4 | 8) => true,      // Palette
            (4, 8 | 16) => true,             // Grayscale + alpha
            (6, 8 | 16) => true,             // RGB + alpha
            _ => false,
        };
        if !valid {
            return Err(ImageError::Corrupt("invalid colour type / bit depth"));
        }
        Ok(Self {
            width,
            height,
            depth,
            colour_type,
            compression,
            filter,
            interlace,
        })
    }
}

/// Number of samples per pixel for a colour type.
fn samples_per_pixel(colour_type: u8) -> usize {
    match colour_type {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => 0,
    }
}

/// Bytes per pixel for filtering (bpp).
fn filter_bpp(depth: u8, colour_type: u8) -> usize {
    let spp = samples_per_pixel(colour_type);
    ((spp * depth as usize + 7) / 8).max(1)
}

/// Unfilters a single scanline.
fn unfilter_scanline(
    filter: u8,
    cur: &mut [u8],
    prev: &[u8],
    bpp: usize,
) -> Result<(), ImageError> {
    match filter {
        0 => filter_none(cur),
        1 => filter_sub(cur, bpp),
        2 => filter_up(cur, prev),
        3 => filter_average(cur, prev, bpp),
        4 => filter_paeth(cur, prev, bpp),
        _ => return Err(ImageError::Corrupt("filter type > 4")),
    }
    Ok(())
}

/// No-op filter.
fn filter_none(_cur: &mut [u8]) {}

/// Sub filter: cur[i] += cur[i - bpp].
fn filter_sub(cur: &mut [u8], bpp: usize) {
    for i in bpp..cur.len() {
        cur[i] = cur[i].wrapping_add(cur[i - bpp]);
    }
}

/// Up filter: cur[i] += prev[i].
fn filter_up(cur: &mut [u8], prev: &[u8]) {
    for i in 0..cur.len() {
        cur[i] = cur[i].wrapping_add(prev[i]);
    }
}

/// Average filter: cur[i] += (cur[i - bpp] + prev[i]) / 2.
fn filter_average(cur: &mut [u8], prev: &[u8], bpp: usize) {
    for i in 0..cur.len() {
        let a = if i >= bpp { u16::from(cur[i - bpp]) } else { 0 };
        let b = u16::from(prev[i]);
        cur[i] = cur[i].wrapping_add(((a + b) / 2) as u8);
    }
}

/// Paeth filter: cur[i] += paeth(cur[i - bpp], prev[i], prev[i - bpp]).
fn filter_paeth(cur: &mut [u8], prev: &[u8], bpp: usize) {
    for i in 0..cur.len() {
        let a = if i >= bpp { u16::from(cur[i - bpp]) } else { 0 };
        let b = u16::from(prev[i]);
        let c = if i >= bpp {
            u16::from(prev[i - bpp])
        } else {
            0
        };
        let pred = paeth(a, b, c);
        cur[i] = cur[i].wrapping_add(pred as u8);
    }
}

/// Paeth predictor (operates on u16 to avoid overflow).
fn paeth(a: u16, b: u16, c: u16) -> u16 {
    let p = i32::from(a) + i32::from(b) - i32::from(c);
    let pa = (p - i32::from(a)).abs();
    let pb = (p - i32::from(b)).abs();
    let pc = (p - i32::from(c)).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Unfilters the entire decompressed image data.
fn unfilter(
    data: &[u8],
    width: u32,
    height: u32,
    depth: u8,
    colour_type: u8,
) -> Result<Vec<u8>, ImageError> {
    let bpp = filter_bpp(depth, colour_type);
    let spp = samples_per_pixel(colour_type);
    let row_bytes = (width as usize * spp * depth as usize + 7) / 8;
    let mut out = Vec::with_capacity(data.len().saturating_sub(height as usize));
    let mut prev = core::iter::repeat_n(0u8, row_bytes).collect::<Vec<u8>>();
    let mut pos = 0;
    for _ in 0..height as usize {
        if pos >= data.len() {
            return Err(ImageError::Truncated);
        }
        let filter = data[pos];
        pos += 1;
        if pos + row_bytes > data.len() {
            return Err(ImageError::Truncated);
        }
        let mut cur = data[pos..pos + row_bytes].to_vec();
        pos += row_bytes;
        unfilter_scanline(filter, &mut cur, &prev, bpp)?;
        out.extend_from_slice(&cur);
        prev = cur;
    }
    Ok(out)
}

/// Adam7 pass parameters: (x0, y0, dx, dy).
const ADAM7: [(usize, usize, usize, usize); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

/// Converts raw sample bytes to ARGB pixels for non-interlaced images.
fn samples_to_argb(
    raw: &[u8],
    width: u32,
    height: u32,
    depth: u8,
    colour_type: u8,
    plte: Option<&[u8]>,
    trns: Option<&[u8]>,
) -> Result<Vec<u32>, ImageError> {
    let spp = samples_per_pixel(colour_type);
    let total_pixels = width as usize * height as usize;
    let mut pixels = Vec::with_capacity(total_pixels);

    let row_stride = (width as usize * spp * depth as usize + 7) / 8;

    let mut sample_buf = [0u16; 4]; // Max 4 samples (RGBA)

    for y in 0..height as usize {
        let row_start = y * row_stride;
        for x in 0..width as usize {
            let pixel_start = row_start + (x * spp * depth as usize) / 8;
            let bit_offset = (x * spp * depth as usize) % 8;
            read_pixel_samples(raw, pixel_start, bit_offset, spp, depth, &mut sample_buf);
            let argb = sample_to_argb(&sample_buf, colour_type, depth, plte, trns)?;
            pixels.push(argb);
        }
    }
    Ok(pixels)
}

/// Extracts `spp` samples at pixel starting at `pixel_start`/`bit_offset`
/// into `sample_buf`, zero-padded when the row runs out.
fn read_pixel_samples(
    raw: &[u8],
    pixel_start: usize,
    bit_offset: usize,
    spp: usize,
    depth: u8,
    sample_buf: &mut [u16; 4],
) {
    for s in 0..spp {
        let sample_bit_start = bit_offset + s * depth as usize;
        let byte_idx = pixel_start + sample_bit_start / 8;
        let bit_idx = sample_bit_start % 8;
        if depth <= 8 {
            let b1 = raw.get(byte_idx).copied().unwrap_or(0);
            let b2 = raw.get(byte_idx + 1).copied().unwrap_or(0);
            let word = (u16::from(b1) << 8) | u16::from(b2);
            sample_buf[s] = (word >> (16 - bit_idx - depth as usize)) & ((1u16 << depth) - 1);
        } else if byte_idx + 1 < raw.len() {
            sample_buf[s] = u16::from_be_bytes([raw[byte_idx], raw[byte_idx + 1]]);
        }
    }
}

/// Converts one pixel's samples (already extracted into `sample_buf`) to an
/// `0xAARRGGBB` value, following the PNG sample-to-colour rules.
fn sample_to_argb(
    sample_buf: &[u16; 4],
    colour_type: u8,
    depth: u8,
    plte: Option<&[u8]>,
    trns: Option<&[u8]>,
) -> Result<u32, ImageError> {
    match colour_type {
        0 => gray_to_argb(sample_buf, depth, trns),
        2 => rgb_to_argb(sample_buf, depth, trns),
        3 => palette_to_argb(sample_buf, plte, trns),
        4 => gray_alpha_to_argb(sample_buf, depth),
        6 => rgba_to_argb(sample_buf, depth),
        _ => Err(ImageError::Corrupt("invalid colour type")),
    }
}

/// Grayscale sample -> `0xAAGGGGGGGG`... (0xAARRGGBB with R=G=B=gray).
fn gray_to_argb(sample_buf: &[u16; 4], depth: u8, trns: Option<&[u8]>) -> Result<u32, ImageError> {
    let g = scale_gray(sample_buf[0], depth);
    let a = match trns {
        Some(t) if t.len() >= 2 => {
            let key = u16::from_be_bytes([t[0], t[1]]);
            if sample_buf[0] == key {
                0
            } else {
                255
            }
        }
        _ => 255,
    };
    Ok(((a as u32) << 24) | ((g as u32) << 16) | ((g as u32) << 8) | (g as u32))
}

/// RGB sample -> `0xAARRGGBB`.
fn rgb_to_argb(sample_buf: &[u16; 4], depth: u8, trns: Option<&[u8]>) -> Result<u32, ImageError> {
    let r = to8(sample_buf[0], depth);
    let g = to8(sample_buf[1], depth);
    let b = to8(sample_buf[2], depth);
    let a = match trns {
        Some(t) if t.len() >= 6 => {
            let kr = u16::from_be_bytes([t[0], t[1]]);
            let kg = u16::from_be_bytes([t[2], t[3]]);
            let kb = u16::from_be_bytes([t[4], t[5]]);
            if sample_buf[0] == kr && sample_buf[1] == kg && sample_buf[2] == kb {
                0
            } else {
                255
            }
        }
        _ => 255,
    };
    Ok(((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
}

/// Palette sample -> `0xAARRGGBB`.
fn palette_to_argb(
    sample_buf: &[u16; 4],
    plte: Option<&[u8]>,
    trns: Option<&[u8]>,
) -> Result<u32, ImageError> {
    let idx = sample_buf[0] as usize;
    let plte = plte.ok_or(ImageError::Corrupt("palette required"))?;
    if idx * 3 + 2 >= plte.len() {
        return Err(ImageError::Corrupt("palette index out of range"));
    }
    let r = plte[idx * 3] as u32;
    let g = plte[idx * 3 + 1] as u32;
    let b = plte[idx * 3 + 2] as u32;
    let a = trns.and_then(|t| t.get(idx).copied()).unwrap_or(255) as u32;
    Ok((a << 24) | (r << 16) | (g << 8) | b)
}

/// Grayscale + alpha sample -> `0xAARRGGBB`.
fn gray_alpha_to_argb(sample_buf: &[u16; 4], depth: u8) -> Result<u32, ImageError> {
    let v = scale_gray(sample_buf[0], depth);
    let a = to8(sample_buf[1], depth);
    Ok(((a as u32) << 24) | ((v as u32) << 16) | ((v as u32) << 8) | (v as u32))
}

/// RGBA sample -> `0xAARRGGBB`.
fn rgba_to_argb(sample_buf: &[u16; 4], depth: u8) -> Result<u32, ImageError> {
    let r = to8(sample_buf[0], depth);
    let g = to8(sample_buf[1], depth);
    let b = to8(sample_buf[2], depth);
    let a = to8(sample_buf[3], depth);
    Ok(((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
}

/// Extracts `spp` samples of `depth` bits from a packed row at pixel index `i` (MSB-first).
/// Returns up to 4 samples, zero-padded when the row runs out.
fn extract_samples(row: &[u8], i: usize, spp: usize, depth: u8) -> [u16; 4] {
    let mut buf = [0u16; 4];
    let pixel_start = (i * spp * depth as usize) / 8;
    let bit_offset = (i * spp * depth as usize) % 8;
    for s in 0..spp {
        let sample_bit_start = bit_offset + s * depth as usize;
        let byte_idx = pixel_start + sample_bit_start / 8;
        let bit_idx = sample_bit_start % 8;
        if depth <= 8 {
            let b1 = row.get(byte_idx).copied().unwrap_or(0);
            let b2 = row.get(byte_idx + 1).copied().unwrap_or(0);
            let word = (u16::from(b1) << 8) | u16::from(b2);
            buf[s] = (word >> (16 - bit_idx - depth as usize)) & ((1u16 << depth) - 1);
        } else if let (Some(&b1), Some(&b2)) = (row.get(byte_idx), row.get(byte_idx + 1)) {
            // 16-bit: two bytes per sample, big-endian.
            buf[s] = u16::from_be_bytes([b1, b2]);
        }
    }
    buf
}

/// Decodes an Adam7-interlaced image. The decompressed data holds 7 passes, each a
/// separate sub-image with its own filter bytes; every sample is placed into its final
/// (x, y) position in the output grid.
fn decode_adam7(
    data: &[u8],
    width: u32,
    height: u32,
    depth: u8,
    colour_type: u8,
    plte: Option<&[u8]>,
    trns: Option<&[u8]>,
) -> Result<Vec<u32>, ImageError> {
    let w = width as usize;
    let h = height as usize;
    let mut pixels = core::iter::repeat_n(0u32, w * h).collect::<Vec<u32>>();
    let mut pos = 0;
    for (x0, y0, dx, dy) in ADAM7 {
        decode_adam7_pass(
            data,
            &mut pos,
            w,
            h,
            depth,
            colour_type,
            plte,
            trns,
            x0,
            y0,
            dx,
            dy,
            &mut pixels,
        )?;
    }
    Ok(pixels)
}

/// Returns `(pass_width, pass_height, pass_row_bytes)` for an Adam7 pass, or `None` if the
/// pass is empty (e.g. an image smaller than the pass's starting offset).
#[allow(clippy::too_many_arguments)]
fn adam7_pass_dims(
    w: usize,
    h: usize,
    depth: u8,
    colour_type: u8,
    x0: usize,
    y0: usize,
    dx: usize,
    dy: usize,
) -> Option<(usize, usize, usize)> {
    let spp = samples_per_pixel(colour_type);
    let pw = (w.saturating_sub(x0) + dx - 1) / dx;
    let ph = (h.saturating_sub(y0) + dy - 1) / dy;
    if pw == 0 || ph == 0 {
        return None;
    }
    let pass_row_bytes = (pw * spp * depth as usize + 7) / 8;
    Some((pw, ph, pass_row_bytes))
}

/// Reads and unfilters one Adam7 pass row, returning the decoded row bytes.
fn read_adam7_row(
    data: &[u8],
    pos: &mut usize,
    pass_row_bytes: usize,
    bpp: usize,
    prev: &[u8],
) -> Result<Vec<u8>, ImageError> {
    if *pos >= data.len() {
        return Err(ImageError::Truncated);
    }
    let filter = data[*pos];
    *pos += 1;
    if *pos + pass_row_bytes > data.len() {
        return Err(ImageError::Truncated);
    }
    let mut cur = data[*pos..*pos + pass_row_bytes].to_vec();
    *pos += pass_row_bytes;
    unfilter_scanline(filter, &mut cur, prev, bpp)?;
    Ok(cur)
}

/// Decodes a single Adam7 pass into `pixels`.
#[allow(clippy::too_many_arguments)]
fn decode_adam7_pass(
    data: &[u8],
    pos: &mut usize,
    w: usize,
    h: usize,
    depth: u8,
    colour_type: u8,
    plte: Option<&[u8]>,
    trns: Option<&[u8]>,
    x0: usize,
    y0: usize,
    dx: usize,
    dy: usize,
    pixels: &mut [u32],
) -> Result<(), ImageError> {
    let dims = match adam7_pass_dims(w, h, depth, colour_type, x0, y0, dx, dy) {
        Some(d) => d,
        None => return Ok(()),
    };
    let (pw, ph, pass_row_bytes) = dims;
    let bpp = filter_bpp(depth, colour_type);
    let spp = samples_per_pixel(colour_type);
    let mut prev = core::iter::repeat_n(0u8, pass_row_bytes).collect::<Vec<u8>>();
    for j in 0..ph {
        let cur = read_adam7_row(data, pos, pass_row_bytes, bpp, &prev)?;
        prev = cur.clone();
        let full_y = y0 + j * dy;
        for i in 0..pw {
            let full_x = x0 + i * dx;
            let samples = extract_samples(&cur, i, spp, depth);
            let argb = sample_to_argb(&samples, colour_type, depth, plte, trns)?;
            pixels[full_y * w + full_x] = argb;
        }
    }
    Ok(())
}

/// Scales a grayscale sample to 8 bits.
fn scale_gray(v: u16, depth: u8) -> u8 {
    if depth == 16 {
        (v >> 8) as u8
    } else if depth == 8 {
        v as u8
    } else {
        let max = (1u32 << depth) - 1;
        ((u32::from(v) * 255) / max) as u8
    }
}

/// Converts a sample to 8 bits (for non-gray, just take high byte for 16-bit).
fn to8(v: u16, depth: u8) -> u8 {
    if depth == 16 {
        (v >> 8) as u8
    } else {
        v as u8
    }
}

/// Decodes a complete PNG file.
pub fn decode(data: &[u8]) -> Result<Image, ImageError> {
    if !is_png(data) {
        return Err(ImageError::NotRecognised);
    }

    let (ihdr, plte, trns, idat_data) = parse_chunks(data)?;
    if ihdr.colour_type == 3 && plte.is_none() {
        return Err(ImageError::Corrupt("palette required for colour type 3"));
    }

    let pixel_count = super::check_dimensions(ihdr.width, ihdr.height)?;

    let decompressed = zlib_decompress(&idat_data, pixel_count * 4)?;

    let pixels = convert_pixels(&decompressed, &ihdr, plte.as_deref(), trns.as_deref())?;

    Ok(Image {
        width: ihdr.width,
        height: ihdr.height,
        pixels,
    })
}

/// Accumulates the chunks parsed during `parse_chunks`.
struct ChunkState {
    ihdr: Option<Ihdr>,
    plte: Option<Vec<u8>>,
    trns: Option<Vec<u8>>,
    idat_data: Vec<u8>,
    seen_ihdr: bool,
    seen_idat: bool,
}

impl ChunkState {
    fn new() -> Self {
        Self {
            ihdr: None,
            plte: None,
            trns: None,
            idat_data: Vec::new(),
            seen_ihdr: false,
            seen_idat: false,
        }
    }
}

/// IHDR, palette, transparency and the concatenated IDAT data.
type Chunks = (Ihdr, Option<Vec<u8>>, Option<Vec<u8>>, Vec<u8>);

/// Parses and validates the PNG chunk stream (IHDR/PLTE/tRNS/IDAT/IEND).
fn parse_chunks(data: &[u8]) -> Result<Chunks, ImageError> {
    let mut state = ChunkState::new();

    for chunk in ChunkIter::new(data) {
        let chunk = chunk?;
        // IHDR must be the first chunk after the PNG signature.
        if !state.seen_ihdr && chunk.kind != ChunkKind::Ihdr {
            return Err(ImageError::Corrupt("IHDR not first"));
        }
        let kind = chunk.kind;
        handle_chunk(&mut state, chunk)?;
        if matches!(kind, ChunkKind::Iend) {
            break;
        }
    }

    let ihdr = state.ihdr.ok_or(ImageError::Corrupt("missing IHDR"))?;
    if !state.seen_idat {
        return Err(ImageError::Corrupt("missing IDAT"));
    }
    Ok((ihdr, state.plte, state.trns, state.idat_data))
}

/// Dispatches a single chunk to its type-specific handler.
fn handle_chunk(state: &mut ChunkState, chunk: Chunk) -> Result<(), ImageError> {
    match chunk.kind {
        ChunkKind::Ihdr => handle_ihdr(state, chunk),
        ChunkKind::Plte => handle_plte(state, chunk),
        ChunkKind::Trns => handle_trns(state, chunk),
        ChunkKind::Idat => handle_idat(state, chunk),
        ChunkKind::Iend => Ok(()),
        ChunkKind::UnknownCritical => Err(ImageError::Unsupported("unknown critical chunk")),
        ChunkKind::Ancillary => Ok(()),
    }
}

fn handle_ihdr(state: &mut ChunkState, chunk: Chunk) -> Result<(), ImageError> {
    if state.seen_ihdr {
        return Err(ImageError::Corrupt("multiple IHDR"));
    }
    state.ihdr = Some(Ihdr::parse(&chunk.data)?);
    state.seen_ihdr = true;
    Ok(())
}

fn handle_plte(state: &mut ChunkState, chunk: Chunk) -> Result<(), ImageError> {
    if state.ihdr.as_ref().is_some_and(|i| i.colour_type == 3)
        && (!chunk.data.len().is_multiple_of(3) || chunk.data.len() > 256 * 3)
    {
        return Err(ImageError::Corrupt("invalid PLTE length"));
    }
    state.plte = Some(chunk.data);
    Ok(())
}

fn handle_trns(state: &mut ChunkState, chunk: Chunk) -> Result<(), ImageError> {
    let ihdr = state
        .ihdr
        .as_ref()
        .ok_or(ImageError::Corrupt("missing IHDR"))?;
    let expected_len = match ihdr.colour_type {
        0 => 2,
        2 => 6,
        3 => chunk.data.len(), // Variable, up to palette size
        _ => return Err(ImageError::Corrupt("tRNS not allowed for this colour type")),
    };
    if ihdr.colour_type != 3 && chunk.data.len() != expected_len {
        return Err(ImageError::Corrupt("invalid tRNS length"));
    }
    if ihdr.colour_type == 3 && chunk.data.len() > state.plte.as_ref().map_or(0, |p| p.len() / 3) {
        return Err(ImageError::Corrupt("tRNS longer than palette"));
    }
    state.trns = Some(chunk.data);
    Ok(())
}

fn handle_idat(state: &mut ChunkState, chunk: Chunk) -> Result<(), ImageError> {
    if !state.seen_ihdr {
        return Err(ImageError::Corrupt("IDAT before IHDR"));
    }
    state.seen_idat = true;
    state.idat_data.extend_from_slice(&chunk.data);
    Ok(())
}

/// Unfilters and converts decompressed image data to ARGB pixels.
fn convert_pixels(
    decompressed: &[u8],
    ihdr: &Ihdr,
    plte: Option<&[u8]>,
    trns: Option<&[u8]>,
) -> Result<Vec<u32>, ImageError> {
    if ihdr.interlace == 0 {
        let unfiltered = unfilter(
            decompressed,
            ihdr.width,
            ihdr.height,
            ihdr.depth,
            ihdr.colour_type,
        )?;
        samples_to_argb(
            &unfiltered,
            ihdr.width,
            ihdr.height,
            ihdr.depth,
            ihdr.colour_type,
            plte,
            trns,
        )
    } else {
        // Adam7 interlaced: de-interlace the 7 passes into a full pixel grid.
        decode_adam7(
            decompressed,
            ihdr.width,
            ihdr.height,
            ihdr.depth,
            ihdr.colour_type,
            plte,
            trns,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    // --- CRC-32 (PNG polynomial, bitwise, no table) ---
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    0xEDB8_8320 ^ (crc >> 1)
                } else {
                    crc >> 1
                };
            }
        }
        crc ^ 0xFFFF_FFFF
    }

    /// Adler-32 of `data`.
    fn adler32(data: &[u8]) -> u32 {
        let mut s1: u32 = 1;
        let mut s2: u32 = 0;
        for &b in data {
            s1 = (s1 + u32::from(b)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        (s2 << 16) | s1
    }

    /// Builds a PNG chunk with correct CRC.
    fn chunk(typ: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&(body.len() as u32).to_be_bytes());
        v.extend_from_slice(typ);
        v.extend_from_slice(body);
        let mut buf = Vec::with_capacity(4 + body.len());
        buf.extend_from_slice(typ);
        buf.extend_from_slice(body);
        v.extend_from_slice(&crc32(&buf).to_be_bytes());
        v
    }

    /// Packs a row of samples (u16 per sample) at `bits` per sample, MSB-first.
    fn pack_row(row: &[u16], bits: u8) -> Vec<u8> {
        if bits >= 8 {
            let nb = (bits / 8) as usize;
            let mut out = Vec::with_capacity(row.len() * nb);
            for s in row {
                // For 8-bit: use low byte. For 16-bit: use both bytes (big-endian).
                if bits == 8 {
                    out.push((*s & 0xFF) as u8);
                } else {
                    out.extend_from_slice(&s.to_be_bytes()[..nb]);
                }
            }
            return out;
        }
        let mut out = Vec::new();
        let mut acc: u16 = 0;
        let mut n = 0u32;
        for &s in row {
            acc = (acc << bits) | s;
            n += u32::from(bits);
            if n == 8 {
                out.push(acc as u8);
                acc = 0;
                n = 0;
            }
        }
        if n > 0 {
            out.push((acc << (8 - n)) as u8);
        }
        out
    }

    /// Paeth predictor (operates on u16 to avoid overflow).
    fn paeth(a: u16, b: u16, c: u16) -> u16 {
        let p = i32::from(a) + i32::from(b) - i32::from(c);
        let pa = (p - i32::from(a)).abs();
        let pb = (p - i32::from(b)).abs();
        let pc = (p - i32::from(c)).abs();
        if pa <= pb && pa <= pc {
            a
        } else if pb <= pc {
            b
        } else {
            c
        }
    }

    /// Applies PNG filtering to `rows` (each row is one scanline without filter byte).
    /// `bpp` = bytes per pixel for filtering. `cycle` is added to row index mod 5.
    fn filter_rows(rows: &[Vec<u8>], bpp: usize, cycle: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut prev = vec![0u8; rows[0].len()];
        for (j, row) in rows.iter().enumerate() {
            let ft = (j + cycle) % 5;
            out.push(ft as u8);
            for (k, &v) in row.iter().enumerate() {
                let a = if k >= bpp { row[k - bpp] as u16 } else { 0 };
                let b = prev[k] as u16;
                let c = if k >= bpp { prev[k - bpp] as u16 } else { 0 };
                let pred = match ft {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => (a + b) / 2,
                    _ => paeth(a, b, c),
                };
                out.push(v.wrapping_sub(pred as u8));
            }
            prev = row.clone();
        }
        out
    }

    /// Wraps `payload` in a zlib stream with stored blocks.
    fn store_zlib(payload: &[u8]) -> Vec<u8> {
        let mut def = Vec::new();
        let mut off = 0;
        loop {
            let n = (payload.len() - off).min(u16::MAX as usize);
            let last = off + n >= payload.len();
            def.push(u8::from(last));
            def.extend_from_slice(&(n as u16).to_le_bytes());
            def.extend_from_slice(&(!(n as u16)).to_le_bytes());
            def.extend_from_slice(&payload[off..off + n]);
            off += n;
            if last {
                break;
            }
        }
        let mut z = vec![0x78, 0x01];
        z.extend_from_slice(&def);
        z.extend_from_slice(&adler32(payload).to_be_bytes());
        z
    }

    /// Number of channels for a PNG colour type.
    fn channels(ctype: u8) -> usize {
        match ctype {
            0 => 1,
            2 => 3,
            3 => 1,
            4 => 2,
            6 => 4,
            _ => panic!("invalid colour type"),
        }
    }

    /// Builds the raw (uncompressed) scanline bytes for an entire image (or pass).
    #[allow(clippy::too_many_arguments)]
    fn build_raw(
        w: usize,
        h: usize,
        depth: u8,
        ctype: u8,
        interlace: bool,
        samples: &[Vec<u16>],
    ) -> Vec<u8> {
        let ch = channels(ctype);
        let bpp = (ch * depth as usize / 8).max(1);
        let _row_bytes = |pw: usize| (pw * ch * depth as usize + 7) / 8;
        let mut raw = Vec::new();

        const ADAM7: [(usize, usize, usize, usize); 7] = [
            (0, 0, 8, 8),
            (4, 0, 8, 8),
            (0, 4, 4, 8),
            (2, 0, 4, 4),
            (0, 2, 2, 4),
            (1, 0, 2, 2),
            (0, 1, 1, 2),
        ];

        let passes: Vec<(usize, usize, usize, usize)> = if interlace {
            ADAM7.to_vec()
        } else {
            vec![(0, 0, 1, 1)]
        };

        for (x0, y0, dx, dy) in passes {
            let pw = ((w - x0) + dx - 1) / dx;
            let ph = ((h - y0) + dy - 1) / dy;
            if pw == 0 || ph == 0 {
                continue;
            }
            let mut rows: Vec<Vec<u8>> = Vec::with_capacity(ph);
            for j in 0..ph {
                let y = y0 + j * dy;
                let mut row = Vec::with_capacity(pw * ch);
                for i in 0..pw {
                    let x = x0 + i * dx;
                    let idx = y * w + x;
                    row.extend_from_slice(&samples[idx]);
                }
                rows.push(pack_row(&row, depth));
            }
            raw.extend_from_slice(&filter_rows(&rows, bpp, x0));
        }
        raw
    }

    /// Assembles a complete PNG from an already-compressed IDAT payload.
    #[allow(clippy::too_many_arguments)]
    fn assemble_png(
        w: u32,
        h: u32,
        depth: u8,
        ctype: u8,
        interlace: bool,
        plte: Option<&[u8]>,
        trns: Option<&[u8]>,
        split: usize,
        idat: &[u8],
    ) -> Vec<u8> {
        let mut data = SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&(w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(h as u32).to_be_bytes());
        ihdr.extend_from_slice(&[depth, ctype, 0, 0, u8::from(interlace)]);
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        if let Some(p) = plte {
            data.extend_from_slice(&chunk(b"PLTE", p));
        }
        if let Some(t) = trns {
            data.extend_from_slice(&chunk(b"tRNS", t));
        }
        if split == 0 {
            data.extend_from_slice(&chunk(b"IDAT", idat));
        } else {
            for part in idat.chunks(split) {
                data.extend_from_slice(&chunk(b"IDAT", part));
            }
        }
        data.extend_from_slice(&chunk(b"IEND", &[]));
        data
    }

    /// High-level builder from sample data.
    #[allow(clippy::too_many_arguments)]
    fn make_png(
        w: usize,
        h: usize,
        depth: u8,
        ctype: u8,
        interlace: bool,
        samples: &[Vec<u16>],
        plte: Option<&[u8]>,
        trns: Option<&[u8]>,
        split: usize,
    ) -> Vec<u8> {
        let raw = build_raw(w, h, depth, ctype, interlace, samples);
        let idat = store_zlib(&raw);
        assemble_png(
            w as u32, h as u32, depth, ctype, interlace, plte, trns, split, &idat,
        )
    }

    /// Expected ARGB for one pixel according to the PNG spec rules implemented here.
    fn expected_argb(ctype: u8, depth: u8, px: &[u16], plte: &[u8], trns: &[u8]) -> u32 {
        fn scale_gray(v: u16, depth: u8) -> u8 {
            if depth == 16 {
                (v >> 8) as u8
            } else if depth == 8 {
                v as u8
            } else {
                let max = (1u32 << depth) - 1;
                ((u32::from(v) * 255) / max) as u8
            }
        }
        fn to8(v: u16, depth: u8) -> u8 {
            if depth == 16 {
                (v >> 8) as u8
            } else {
                v as u8
            }
        }
        match ctype {
            0 => {
                let g = scale_gray(px[0], depth);
                let a = if trns.len() >= 2 {
                    let key = u16::from_be_bytes([trns[0], trns[1]]);
                    if px[0] == key {
                        0
                    } else {
                        255
                    }
                } else {
                    255
                };
                ((a as u32) << 24) | ((g as u32) << 16) | ((g as u32) << 8) | (g as u32)
            }
            2 => {
                let r = to8(px[0], depth);
                let g = to8(px[1], depth);
                let b = to8(px[2], depth);
                let a = if trns.len() >= 6 {
                    let kr = u16::from_be_bytes([trns[0], trns[1]]);
                    let kg = u16::from_be_bytes([trns[2], trns[3]]);
                    let kb = u16::from_be_bytes([trns[4], trns[5]]);
                    if px[0] == kr && px[1] == kg && px[2] == kb {
                        0
                    } else {
                        255
                    }
                } else {
                    255
                };
                ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
            }
            3 => {
                let idx = px[0] as usize;
                if idx * 3 + 2 >= plte.len() {
                    panic!("palette index out of range");
                }
                let r = plte[idx * 3] as u32;
                let g = plte[idx * 3 + 1] as u32;
                let b = plte[idx * 3 + 2] as u32;
                let a = trns.get(idx).copied().unwrap_or(255) as u32;
                (a << 24) | (r << 16) | (g << 8) | b
            }
            4 => {
                let v = scale_gray(px[0], depth);
                let a = to8(px[1], depth);
                ((a as u32) << 24) | ((v as u32) << 16) | ((v as u32) << 8) | (v as u32)
            }
            6 => {
                let r = to8(px[0], depth);
                let g = to8(px[1], depth);
                let b = to8(px[2], depth);
                let a = to8(px[3], depth);
                ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
            }
            _ => panic!("invalid colour type"),
        }
    }

    // --- Basic signature ---
    #[test]
    fn is_png_detects_signature() {
        assert!(is_png(&SIGNATURE));
        assert!(!is_png(b"not a png"));
    }

    #[test]
    fn rejects_bad_signature() {
        assert_eq!(decode(b"not a png").unwrap_err(), ImageError::NotRecognised);
    }

    // --- Colour type tests ---
    #[test]
    fn decodes_gray8() {
        let w = 3;
        let h = 2;
        let samples: Vec<Vec<u16>> = (0..w * h).map(|i| vec![(i * 85) as u16]).collect();
        let png = make_png(w, h, 8, 0, false, &samples, None, None, 0);
        let img = decode(&png).unwrap();
        assert_eq!(img.width, 3);
        assert_eq!(img.height, 2);
        for (i, px) in samples.iter().enumerate() {
            assert_eq!(img.pixels[i], expected_argb(0, 8, px, &[], &[]));
        }
    }

    #[test]
    fn decodes_rgb8() {
        let w = 2;
        let h = 2;
        let samples: Vec<Vec<u16>> = vec![
            vec![255, 0, 0],
            vec![0, 255, 0],
            vec![0, 0, 255],
            vec![255, 255, 0],
        ];
        let png = make_png(w, h, 8, 2, false, &samples, None, None, 0);
        let img = decode(&png).unwrap();
        for (i, px) in samples.iter().enumerate() {
            assert_eq!(img.pixels[i], expected_argb(2, 8, px, &[], &[]));
        }
    }

    #[test]
    fn decodes_rgba8() {
        let w = 2;
        let h = 1;
        let samples: Vec<Vec<u16>> = vec![vec![100, 150, 200, 255], vec![50, 60, 70, 128]];
        let png = make_png(w, h, 8, 6, false, &samples, None, None, 0);
        let img = decode(&png).unwrap();
        for (i, px) in samples.iter().enumerate() {
            assert_eq!(img.pixels[i], expected_argb(6, 8, px, &[], &[]));
        }
    }

    #[test]
    fn decodes_gray_alpha8() {
        let w = 2;
        let h = 1;
        let samples: Vec<Vec<u16>> = vec![vec![128, 255], vec![64, 128]];
        let png = make_png(w, h, 8, 4, false, &samples, None, None, 0);
        let img = decode(&png).unwrap();
        for (i, px) in samples.iter().enumerate() {
            assert_eq!(img.pixels[i], expected_argb(4, 8, px, &[], &[]));
        }
    }

    // --- Sub-byte depths ---
    #[test]
    fn scales_sub_byte_grey_depths() {
        // 1-bit: 0/1 -> 0/255
        let samples = vec![vec![0], vec![1]];
        let png = make_png(2, 1, 1, 0, false, &samples, None, None, 0);
        let img = decode(&png).unwrap();
        assert_eq!(img.pixels[0], 0xFF000000);
        assert_eq!(img.pixels[1], 0xFFFFFFFF);

        // 2-bit: 0..3 -> 0, 85, 170, 255
        let samples = vec![vec![0], vec![1], vec![2], vec![3]];
        let png = make_png(4, 1, 2, 0, false, &samples, None, None, 0);
        let img = decode(&png).unwrap();
        assert_eq!(img.pixels[0], 0xFF000000);
        assert_eq!(img.pixels[1], 0xFF555555);
        assert_eq!(img.pixels[2], 0xFFAAAAAA);
        assert_eq!(img.pixels[3], 0xFFFFFFFF);

        // 4-bit: 0..15 -> * 17
        let samples = vec![vec![0], vec![8], vec![15]];
        let png = make_png(3, 1, 4, 0, false, &samples, None, None, 0);
        let img = decode(&png).unwrap();
        assert_eq!(img.pixels[0], 0xFF000000);
        assert_eq!(img.pixels[1], 0xFF888888);
        assert_eq!(img.pixels[2], 0xFFFFFFFF);
    }

    // --- 16-bit ---
    #[test]
    fn decodes_gray16_high_byte() {
        let samples = vec![vec![0x0100], vec![0xFFFF]];
        let png = make_png(2, 1, 16, 0, false, &samples, None, None, 0);
        let img = decode(&png).unwrap();
        // 16-bit gray -> high byte only
        assert_eq!(img.pixels[0], 0xFF010101);
        assert_eq!(img.pixels[1], 0xFFFFFFFF);
    }

    #[test]
    fn decodes_rgb16() {
        let samples = vec![vec![0x0100, 0x0200, 0x0300]];
        let png = make_png(1, 1, 16, 2, false, &samples, None, None, 0);
        let img = decode(&png).unwrap();
        assert_eq!(img.pixels[0], 0xFF010203);
    }

    // --- Palette + tRNS ---
    #[test]
    fn decodes_palette_with_trns() {
        let plte = vec![255, 0, 0, 0, 255, 0, 0, 0, 255];
        let trns = vec![255, 128, 0];
        let samples = vec![vec![0], vec![1], vec![2]];
        let png = make_png(3, 1, 8, 3, false, &samples, Some(&plte), Some(&trns), 0);
        let img = decode(&png).unwrap();
        assert_eq!(img.pixels[0], 0xFF_FF0000); // opaque
        assert_eq!(img.pixels[1], 0x80_00FF00); // semi
        assert_eq!(img.pixels[2], 0x00_0000FF); // transparent
    }

    #[test]
    fn rejects_palette_index_past_end() {
        let plte = vec![10, 20, 30];
        let samples = vec![vec![5]];
        let png = make_png(1, 1, 4, 3, false, &samples, Some(&plte), None, 0);
        assert!(matches!(decode(&png), Err(ImageError::Corrupt(_))));
    }

    // --- tRNS colour key ---
    #[test]
    fn applies_grey_transparency_key() {
        let trns = vec![0x00, 0x80]; // key = 128
        let samples = vec![vec![127], vec![128], vec![129]];
        let png = make_png(3, 1, 8, 0, false, &samples, None, Some(&trns), 0);
        let img = decode(&png).unwrap();
        assert_eq!(img.pixels[0], 0xFF7F7F7F);
        assert_eq!(img.pixels[1], 0x00808080);
        assert_eq!(img.pixels[2], 0xFF818181);
    }

    #[test]
    fn applies_rgb_transparency_key() {
        let trns = vec![0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF]; // key = (255,255,255)
        let samples = vec![
            vec![254, 255, 255],
            vec![255, 255, 255],
            vec![255, 254, 255],
        ];
        let png = make_png(3, 1, 8, 2, false, &samples, None, Some(&trns), 0);
        let img = decode(&png).unwrap();
        assert_eq!(img.pixels[0], 0xFFFEFFFF);
        assert_eq!(img.pixels[1], 0x00FFFFFF);
        assert_eq!(img.pixels[2], 0xFFFFFEFF);
    }

    // --- Filters ---
    #[test]
    fn decodes_rgb8_with_all_filters() {
        let w = 4;
        let h = 5;
        let samples: Vec<Vec<u16>> = (0..w * h)
            .map(|i| {
                vec![
                    ((i * 7) % 256) as u16,
                    ((i * 11) % 256) as u16,
                    ((i * 13) % 256) as u16,
                ]
            })
            .collect();
        let png = make_png(w, h, 8, 2, false, &samples, None, None, 0);
        let img = decode(&png).unwrap();
        for (i, px) in samples.iter().enumerate() {
            assert_eq!(
                img.pixels[i],
                expected_argb(2, 8, px, &[], &[]),
                "pixel {}",
                i
            );
        }
    }

    // --- Interlace ---
    #[test]
    fn decodes_adam7_interlaced() {
        // 8x8 image so all passes have at least 1 pixel.
        let w = 8;
        let h = 8;
        let samples: Vec<Vec<u16>> = (0..w * h).map(|i| vec![((i * 31) % 256) as u16]).collect();
        let png = make_png(w, h, 8, 0, true, &samples, None, None, 0);
        let img = decode(&png).unwrap();
        for (i, px) in samples.iter().enumerate() {
            assert_eq!(
                img.pixels[i],
                expected_argb(0, 8, px, &[], &[]),
                "pixel {}",
                i
            );
        }
    }

    #[test]
    fn decodes_adam7_interlaced_gray_alpha16() {
        let w = 8;
        let h = 8;
        let samples: Vec<Vec<u16>> = (0..w * h)
            .map(|i| vec![((i * 31) % 65536) as u16, ((i * 17) % 65536) as u16])
            .collect();
        let png = make_png(w, h, 16, 4, true, &samples, None, None, 0);
        let img = decode(&png).unwrap();
        for (i, px) in samples.iter().enumerate() {
            assert_eq!(
                img.pixels[i],
                expected_argb(4, 16, px, &[], &[]),
                "pixel {}",
                i
            );
        }
    }

    // --- Multiple IDAT ---
    #[test]
    fn decodes_multiple_idat_chunks() {
        let w = 4;
        let h = 4;
        let samples: Vec<Vec<u16>> = (0..w * h).map(|i| vec![((i * 31) % 256) as u16]).collect();
        let png = make_png(w, h, 8, 0, false, &samples, None, None, 50); // split IDAT
        let img = decode(&png).unwrap();
        for (i, px) in samples.iter().enumerate() {
            assert_eq!(
                img.pixels[i],
                expected_argb(0, 8, px, &[], &[]),
                "pixel {}",
                i
            );
        }
    }

    // --- Ancillary chunks ignored ---
    #[test]
    fn ignores_ancillary_chunks() {
        let w = 2;
        let h = 1;
        let samples: Vec<Vec<u16>> = vec![vec![0], vec![255]];
        let raw = build_raw(w, h, 8, 0, false, &samples);
        let idat = store_zlib(&raw);
        let mut data = SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&(w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(h as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        // tEXt (ancillary) before IDAT
        data.extend_from_slice(&chunk(b"tEXt", b"key\0value"));
        data.extend_from_slice(&chunk(b"IDAT", &idat));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        let img = decode(&data).unwrap();
        assert_eq!(img.pixels[0], 0xFF000000);
        assert_eq!(img.pixels[1], 0xFFFFFFFF);
    }

    // --- Rejection tests ---
    #[test]
    fn rejects_bad_crc_on_chunk() {
        let w = 1;
        let h = 1;
        let samples = vec![vec![0]];
        let mut data = make_png(w, h, 8, 0, false, &samples, None, None, 0);
        // Corrupt the IHDR CRC (last 4 bytes before IDAT).
        // Find the IHDR chunk and flip a bit in its CRC.
        // IHDR is at offset 8 (signature) + 4 (len) + 4 (type) + 13 (data) = 29..32 is CRC.
        data[31] ^= 0xFF;
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));
    }

    #[test]
    fn rejects_bad_compression_filter_method() {
        let samples = vec![vec![0]];
        // compression method 1
        let mut data = SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 1, 0, 0]);
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        let raw = build_raw(1, 1, 8, 0, false, &samples);
        let idat = store_zlib(&raw);
        data.extend_from_slice(&chunk(b"IDAT", &idat));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));

        // filter method 1
        let mut data = SIGNATURE.to_vec();
        ihdr[10] = 1; // filter byte
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        data.extend_from_slice(&chunk(b"IDAT", &idat));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));
    }

    #[test]
    fn rejects_bad_interlace_value() {
        let samples = vec![vec![0]];
        let mut data = SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 2]); // interlace = 2
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        let raw = build_raw(1, 1, 8, 0, false, &samples);
        let idat = store_zlib(&raw);
        data.extend_from_slice(&chunk(b"IDAT", &idat));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));
    }

    #[test]
    fn rejects_zero_dimensions() {
        let _samples = [vec![0]];
        let mut data = SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&0u32.to_be_bytes()); // width 0
        ihdr.extend_from_slice(&4u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        let raw = build_raw(
            4,
            4,
            8,
            0,
            false,
            &(0..16).map(|i| vec![i as u16]).collect::<Vec<_>>(),
        );
        let idat = store_zlib(&raw);
        data.extend_from_slice(&chunk(b"IDAT", &idat));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::TooLarge)));

        // height 0
        let mut data = SIGNATURE.to_vec();
        ihdr[0..4].copy_from_slice(&4u32.to_be_bytes());
        ihdr[4..8].copy_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        data.extend_from_slice(&chunk(b"IDAT", &idat));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::TooLarge)));
    }

    #[test]
    fn rejects_dimensions_over_limit() {
        let samples = vec![vec![0]];
        let mut data = SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&100000u32.to_be_bytes());
        ihdr.extend_from_slice(&100000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        let raw = build_raw(1, 1, 8, 6, false, &samples);
        let idat = store_zlib(&raw);
        data.extend_from_slice(&chunk(b"IDAT", &idat));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::TooLarge)));
    }

    #[test]
    fn rejects_missing_ihdr() {
        let samples = vec![vec![0]];
        let raw = build_raw(1, 1, 8, 0, false, &samples);
        let idat = store_zlib(&raw);
        let mut data = SIGNATURE.to_vec();
        data.extend_from_slice(&chunk(b"PLTE", &[10, 20, 30])); // PLTE before IHDR
        data.extend_from_slice(&chunk(b"IDAT", &idat));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));
    }

    #[test]
    fn rejects_ihdr_not_first() {
        let samples = vec![vec![0]];
        let raw = build_raw(1, 1, 8, 0, false, &samples);
        let idat = store_zlib(&raw);
        let mut data = SIGNATURE.to_vec();
        data.extend_from_slice(&chunk(b"tEXt", b"k\0v")); // ancillary before IHDR
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        data.extend_from_slice(&chunk(b"IDAT", &idat));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));
    }

    #[test]
    fn rejects_missing_idat() {
        let mut data = SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&4u32.to_be_bytes());
        ihdr.extend_from_slice(&4u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));
    }

    #[test]
    fn rejects_truncated_chunk_header() {
        // Valid file cut to 20 bytes (mid-IHDR)
        let (w, h) = (4, 3);
        let samples: Vec<Vec<u16>> = (0..w * h).map(|i| vec![(i * 7 % 256) as u16]).collect();
        let mut data = make_png(w, h, 8, 0, false, &samples, None, None, 0);
        data.truncate(20);
        assert!(matches!(decode(&data), Err(ImageError::Truncated)));
    }

    #[test]
    fn rejects_invalid_colour_type_bit_depth() {
        // type 0 with depth 3
        let data = make_png(1, 1, 3, 0, false, &[vec![0]], None, None, 0);
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));
        // type 3 with depth 16
        let plte = vec![10, 20, 30];
        let data = make_png(1, 1, 16, 3, false, &[vec![0]], Some(&plte), None, 0);
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));
        // type 6 with depth 4
        let data = make_png(1, 1, 4, 6, false, &[vec![0, 0, 0, 0]], None, None, 0);
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));
    }

    #[test]
    fn rejects_invalid_palette_index() {
        // Palette has 2 entries, but image uses index 5.
        let plte: Vec<u8> = vec![10, 20, 30, 40, 50, 60];
        let samples: Vec<Vec<u16>> = vec![vec![5]];
        let data = make_png(1, 1, 4, 3, false, &samples, Some(&plte), None, 0);
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));
    }

    #[test]
    fn rejects_wrong_adler_checksum() {
        let w = 2;
        let h = 1;
        let samples: Vec<Vec<u16>> = vec![vec![0], vec![255]];
        let raw = build_raw(w, h, 8, 0, false, &samples);
        let idat = store_zlib(&raw);
        let mut data = SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&(w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(h as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        data.extend_from_slice(&chunk(b"IDAT", &idat));
        // Corrupt the Adler-32 (last 4 bytes of zlib stream, before IEND).
        // IEND chunk starts at end - 12 (4 len + 4 type + 4 CRC).
        // The zlib stream ends 4 bytes before that.
        let zlib_end = data.len() - 12;
        data[zlib_end - 1] ^= 0xFF;
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));
    }

    #[test]
    fn rejects_filter_byte_above_four() {
        let w = 1;
        let h = 1;
        let samples = vec![vec![0]];
        let raw = build_raw(w, h, 8, 0, false, &samples);
        // Manually craft IDAT with filter byte 5.
        let mut def = Vec::new();
        def.push(1); // final block
        def.extend_from_slice(&(2u16).to_le_bytes()); // LEN=2
        def.extend_from_slice(&(!2u16).to_le_bytes()); // NLEN
        def.push(5); // filter 5 (invalid)
        def.push(0); // pixel
        let mut z = vec![0x78, 0x01];
        z.extend_from_slice(&def);
        z.extend_from_slice(&adler32(&raw).to_be_bytes());

        let mut data = SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&(w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(h as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        data.extend_from_slice(&chunk(b"IDAT", &z));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::Corrupt(_))));
    }

    #[test]
    fn rejects_idat_shorter_than_image() {
        let w = 4;
        let h = 4;
        let samples: Vec<Vec<u16>> = (0..w * h).map(|i| vec![(i * 7 % 256) as u16]).collect();
        let raw = build_raw(w, h, 8, 0, false, &samples);
        let idat = store_zlib(&raw);
        let mut data = SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&(w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(h as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        // Truncate IDAT data.
        data.extend_from_slice(&chunk(b"IDAT", &idat[..idat.len() / 2]));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::Truncated)));
    }

    #[test]
    fn rejects_unknown_critical_chunk() {
        let w = 1;
        let h = 1;
        let samples = vec![vec![0]];
        let raw = build_raw(w, h, 8, 0, false, &samples);
        let idat = store_zlib(&raw);
        let mut data = SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&(w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(h as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        data.extend_from_slice(&chunk(b"IHDR", &ihdr));
        data.extend_from_slice(&chunk(b"CRIT", b"critical chunk")); // unknown critical
        data.extend_from_slice(&chunk(b"IDAT", &idat));
        data.extend_from_slice(&chunk(b"IEND", &[]));
        assert!(matches!(decode(&data), Err(ImageError::Unsupported(_))));
    }
}
