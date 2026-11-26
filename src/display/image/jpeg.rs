//! Baseline JPEG (JFIF) decoder.
//!
//! Supports sequential Huffman-coded baseline (SOF0/SOF1) and Extended
//! Sequential files: greyscale, YCbCr 4:4:4 / 4:2:2 / 4:2:0 with sampling
//! factors in 1..=2, Adobe APP14 transform 0 (already RGB), 8-bit and 16-bit
//! quantisation tables, restart markers, byte stuffing and 0xFF fill bytes.
//! Malformed input always yields an [`ImageError`] instead of a panic.

use super::{check_dimensions, Image, ImageError};
use alloc::vec;
use alloc::vec::Vec;

// ----------------------------------------------------------------------------
// Constants
// ----------------------------------------------------------------------------

/// Zig-zag position `z` maps to the natural (row-major) coefficient index
/// `ZIGZAG[z]`. Quantisation tables are stored in zig-zag order.
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Fast Huffman lookup table width, in bits.
const FAST_BITS: u32 = 9;

/// Size of the fast lookup table (`1 << FAST_BITS`).
const FAST_SIZE: usize = 1 << FAST_BITS;

/// Sentinel value in a fast lookup table: no code of at most [`FAST_BITS`] bits.
const FAST_INVALID: u16 = 0xFFFF;

/// 1-D IDCT basis matrix `A[n][k] = C(k) * cos((2n+1)k*pi/16)`,
/// with `C(0) = 1/sqrt(2)`. Stored as `f32` so the separable two-pass IDCT
/// keeps full intermediate precision (no per-pass rounding loss).
const IDCT_BASIS: [[f32; 8]; 8] = [
    [
        core::f32::consts::FRAC_1_SQRT_2,
        0.980785f32,
        0.923880f32,
        0.831470f32,
        core::f32::consts::FRAC_1_SQRT_2,
        0.555570f32,
        0.382683f32,
        0.195090f32,
    ],
    [
        core::f32::consts::FRAC_1_SQRT_2,
        0.831470f32,
        0.382683f32,
        -0.195090f32,
        -core::f32::consts::FRAC_1_SQRT_2,
        -0.980785f32,
        -0.923880f32,
        -0.555570f32,
    ],
    [
        core::f32::consts::FRAC_1_SQRT_2,
        0.555570f32,
        -0.382683f32,
        -0.980785f32,
        -core::f32::consts::FRAC_1_SQRT_2,
        0.195090f32,
        0.923880f32,
        0.831470f32,
    ],
    [
        core::f32::consts::FRAC_1_SQRT_2,
        0.195090f32,
        -0.923880f32,
        -0.555570f32,
        core::f32::consts::FRAC_1_SQRT_2,
        0.831470f32,
        -0.382683f32,
        -0.980785f32,
    ],
    [
        core::f32::consts::FRAC_1_SQRT_2,
        -0.195090f32,
        -0.923880f32,
        0.555570f32,
        core::f32::consts::FRAC_1_SQRT_2,
        -0.831470f32,
        -0.382683f32,
        0.980785f32,
    ],
    [
        core::f32::consts::FRAC_1_SQRT_2,
        -0.555570f32,
        -0.382683f32,
        0.980785f32,
        -core::f32::consts::FRAC_1_SQRT_2,
        -0.195090f32,
        0.923880f32,
        -0.831470f32,
    ],
    [
        core::f32::consts::FRAC_1_SQRT_2,
        -0.831470f32,
        0.382683f32,
        0.195090f32,
        -core::f32::consts::FRAC_1_SQRT_2,
        0.980785f32,
        -0.923880f32,
        0.555570f32,
    ],
    [
        core::f32::consts::FRAC_1_SQRT_2,
        -0.980785f32,
        0.923880f32,
        -0.831470f32,
        core::f32::consts::FRAC_1_SQRT_2,
        -0.555570f32,
        0.382683f32,
        -0.195090f32,
    ],
];

/// Fixed-point (12-bit) coefficient of `1.402` for Cr in YCbCr to RGB.
const FIX_1_402: i32 = 5743;

/// Fixed-point (12-bit) coefficient of `0.344136` for Cb in YCbCr to RGB.
const FIX_0_344136: i32 = 1410;

/// Fixed-point (12-bit) coefficient of `0.714136` for Cr in YCbCr to RGB.
const FIX_0_714136: i32 = 2925;

/// Fixed-point (12-bit) coefficient of `1.772` for Cb in YCbCr to RGB.
const FIX_1_772: i32 = 7258;

/// Fixed-point scale (2^12) used by the colour-conversion constants.
const FIX_SCALE: i32 = 4096;

/// JPEG marker: start of image.
const MARKER_SOI: u8 = 0xD8;

/// JPEG marker: end of image.
const MARKER_EOI: u8 = 0xD9;

/// JPEG marker: start of frame, baseline DCT.
const MARKER_SOF0: u8 = 0xC0;

/// JPEG marker: start of frame, extended DCT (same layout as baseline).
const MARKER_SOF1: u8 = 0xC1;

/// JPEG marker: define quantisation table.
const MARKER_DQT: u8 = 0xDB;

/// JPEG marker: define Huffman table.
const MARKER_DHT: u8 = 0xC4;

/// JPEG marker: define restart interval.
const MARKER_DRI: u8 = 0xDD;

/// JPEG marker: start of scan.
const MARKER_SOS: u8 = 0xDA;

/// Highest JPEG SOF marker code.
const MARKER_SOF_MAX: u8 = 0xCF;

// ----------------------------------------------------------------------------
// Public API
// ----------------------------------------------------------------------------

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
    let mut dec = Decoder::new(data)?;
    dec.parse_headers()?;
    dec.decode_image()
}

// ----------------------------------------------------------------------------
// Huffman decoding
// ----------------------------------------------------------------------------

/// A derived Huffman table: a fast lookup for codes up to [`FAST_BITS`] bits
/// plus a canonical (min/max/valptr) path for longer codes.
struct HuffTable {
    look: [u16; FAST_SIZE],
    min: [i32; 17],
    max: [i32; 17],
    valptr: [i16; 17],
    vals: [u8; 256],
}

impl HuffTable {
    /// Builds a table from bit counts `bits[1..16]` and the matching symbols,
    /// exactly as JPEG defines Huffman tables (ITU-T81 Figure C.2/C.3).
    fn build(bits: &[u8; 17], vals: &[u8]) -> Result<Self, ImageError> {
        let (huffsize, total) = count_lengths(bits)?;
        if total == 0 {
            return Err(ImageError::Corrupt("Huffman table is empty"));
        }
        let huffcode = assign_canonical_codes(&huffsize, total);
        let (min, max, valptr, vals_arr) = build_per_length_tables(bits, &huffcode, vals);
        let look = build_fast_lookup(bits, &huffcode, &vals_arr);
        Ok(Self {
            look,
            min,
            max,
            valptr,
            vals: vals_arr,
        })
    }

    /// Decodes one symbol, advancing the bit reader past its code.
    fn decode(&self, br: &mut BitReader) -> Result<u16, ImageError> {
        // Fast path: codes of FAST_BITS or fewer bits via a 9-bit lookup table.
        // `peek` does not consume bits, so on a hit we drop exactly the code
        // length reported by the table entry.
        let entry = self.look[br.peek(FAST_BITS) as usize];
        if entry != FAST_INVALID {
            br.drop(u32::from(entry >> 8));
            return Ok(entry & 0xFF);
        }
        // Slow path: codes longer than FAST_BITS bits. Accumulate the full
        // code bit by bit; lengths <= FAST_BITS were already ruled out above.
        let mut code = 0u32;
        for length in 1..=16usize {
            code = (code << 1) | u32::from(br.get_bit()?);
            if length <= FAST_BITS as usize {
                continue;
            }
            if self.max[length] >= 0
                && code >= self.min[length] as u32
                && code <= self.max[length] as u32
            {
                let idx = self.valptr[length] as usize + (code - self.min[length] as u32) as usize;
                return Ok(u16::from(self.vals[idx]));
            }
        }
        Err(ImageError::Corrupt("invalid Huffman code"))
    }
}

/// Counts symbols per code length from `bits[1..16]`, filling `huffsize`.
fn count_lengths(bits: &[u8; 17]) -> Result<([u8; 257], usize), ImageError> {
    let mut huffsize = [0u8; 257];
    let mut total = 0usize;
    for length in 1..=16 {
        let count = bits[length] as usize;
        if count > 256 - total {
            return Err(ImageError::Corrupt("Huffman table has too many codes"));
        }
        for _ in 0..count {
            huffsize[total] = length as u8;
            total += 1;
        }
    }
    Ok((huffsize, total))
}

/// Assigns canonical Huffman codes to each symbol in symbol order.
fn assign_canonical_codes(huffsize: &[u8; 257], total: usize) -> [u32; 257] {
    let mut huffcode = [0u32; 257];
    let mut code = 0u32;
    let mut length = huffsize[0];
    let mut i = 0;
    while i < total {
        while i < total && huffsize[i] == length {
            huffcode[i] = code;
            code += 1;
            i += 1;
        }
        code <<= 1;
        length += 1;
    }
    huffcode
}

/// Builds per-length min/max/valptr tables and copies symbols into `vals_arr`.
fn build_per_length_tables(
    bits: &[u8; 17],
    huffcode: &[u32; 257],
    vals: &[u8],
) -> ([i32; 17], [i32; 17], [i16; 17], [u8; 256]) {
    let mut min = [-1i32; 17];
    let mut max = [-1i32; 17];
    let mut valptr = [0i16; 17];
    let mut vals_arr = [0u8; 256];
    let mut i = 0;
    for length in 1..=16 {
        let count = bits[length] as usize;
        if count == 0 {
            continue;
        }
        min[length] = huffcode[i] as i32;
        max[length] = huffcode[i + count - 1] as i32;
        valptr[length] = i as i16;
        for _v in 0..count {
            vals_arr[i] = vals[i];
            i += 1;
        }
    }
    (min, max, valptr, vals_arr)
}

/// Fills the fast lookup table for codes of `FAST_BITS` or fewer bits.
fn build_fast_lookup(
    bits: &[u8; 17],
    huffcode: &[u32; 257],
    vals_arr: &[u8; 256],
) -> [u16; FAST_SIZE] {
    let mut look = [FAST_INVALID; FAST_SIZE];
    let mut i = 0;
    for length in 1..=(FAST_BITS as usize) {
        let count = bits[length] as usize;
        if count == 0 {
            continue;
        }
        let align = FAST_BITS - length as u32;
        for _ in 0..count {
            let entry = ((length as u16) << 8) | vals_arr[i] as u16;
            let start = (huffcode[i] as usize) << align;
            for slot in start..start + (1usize << align) {
                look[slot] = entry;
            }
            i += 1;
        }
    }
    look
}

// ---------------------------------------------------------------------------
// Bit reader
// ---------------------------------------------------------------------------

/// MSB-first bit reader over JPEG entropy-coded data.
///
/// Byte stuffing (`0xFF 0x00`) is removed and any marker terminates the stream
/// with [`BitReader::stopped`] set, so an unterminated scan is reported as
/// [`ImageError::Truncated`] rather than running off the end of the file.
struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    cnt: u32,
    stopped: bool,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            acc: 0,
            cnt: 0,
            stopped: false,
        }
    }

    /// Returns the next entropy byte, undoing byte stuffing, or `None` when the
    /// data ends or a marker is reached (without consuming the marker).
    fn next_byte(&mut self) -> Option<u8> {
        while let Some(&b) = self.data.get(self.pos) {
            self.pos += 1;
            if b != 0xFF {
                return Some(b);
            }
            match self.data.get(self.pos) {
                Some(&0x00) => {
                    self.pos += 1;
                    return Some(0xFF);
                }
                _ => break,
            }
        }
        self.stopped = true;
        None
    }

    /// Top-loads the 64-bit accumulator with at least 57 buffered bits.
    /// Returns early if the stream is stopped (marker or end of data reached),
    /// so a marker byte left at `pos` is not consumed as entropy data.
    fn refill(&mut self) {
        if self.stopped {
            return;
        }
        while self.cnt <= 56 {
            match self.next_byte() {
                Some(b) => {
                    self.acc = (self.acc << 8) | u64::from(b);
                    self.cnt += 8;
                }
                None => return,
            }
        }
    }

    /// Looks at the next `n` bits without consuming them (pads with zeros at
    /// the end of the stream).
    fn peek(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        self.refill();
        if self.cnt >= n {
            (self.acc >> (self.cnt - n)) as u32 & ((1 << n) - 1)
        } else {
            ((self.acc << (n - self.cnt)) as u32) & ((1 << n) - 1)
        }
    }

    /// Consumes `n` bits.
    fn drop(&mut self, n: u32) {
        self.cnt = self.cnt.saturating_sub(n);
    }

    /// Reads a single bit.
    fn get_bit(&mut self) -> Result<u8, ImageError> {
        if self.cnt == 0 {
            self.refill();
            if self.cnt == 0 {
                if self.stopped {
                    return Err(ImageError::Truncated);
                }
                return Err(ImageError::Corrupt("bit stream exhausted"));
            }
        }
        let bit = ((self.acc >> (self.cnt - 1)) & 1) as u8;
        self.cnt -= 1;
        Ok(bit)
    }

    /// Reads `n` bits as an unsigned value.
    fn get_bits(&mut self, n: u32) -> Result<u32, ImageError> {
        if n == 0 {
            return Ok(0);
        }
        if self.cnt < n {
            self.refill();
            if self.cnt < n {
                if self.stopped {
                    return Err(ImageError::Truncated);
                }
                return Err(ImageError::Corrupt("bit stream exhausted"));
            }
        }
        let v = ((self.acc >> (self.cnt - n)) as u32) & ((1 << n) - 1);
        self.cnt -= n;
        Ok(v)
    }

    /// Discards the accumulator and the partial byte, leaving the reader at the
    /// next byte boundary (used before a restart marker). `pos` already points
    /// at the next unconsumed byte because `next_byte()` never consumes a marker
    /// byte, so only `acc`, `cnt` and `stopped` need resetting.
    fn align(&mut self) {
        self.acc = 0;
        self.cnt = 0;
        self.stopped = false;
    }

    /// Reads the next marker code, skipping any 0xFF fill bytes.
    /// `next_byte()` leaves `pos` pointing at the byte after a 0xFF that starts
    /// a marker, so when it returns `None` we read the marker byte directly.
    fn read_marker(&mut self) -> Result<u8, ImageError> {
        loop {
            match self.next_byte() {
                Some(0xFF) => continue,
                Some(m) => return Ok(m),
                None => {
                    let m = match self.data.get(self.pos) {
                        Some(m) => *m,
                        None => return Err(ImageError::Truncated),
                    };
                    self.pos += 1;
                    if m != 0xFF {
                        return Ok(m);
                    }
                    // 0xFF fill byte: keep scanning
                }
            }
        }
    }
}

// ----------------------------------------------------------------------------
// Colour conversion
// ----------------------------------------------------------------------------

/// Converts one YCbCr pixel to a straight-alpha `0xFFRRGGBB` word.
fn ycbcr_to_rgb(y: u8, cb: u8, cr: u8) -> u32 {
    let y = i32::from(y);
    let cb = i32::from(cb) - 128;
    let cr = i32::from(cr) - 128;
    let r = y + ((FIX_1_402 * cr + FIX_SCALE / 2) >> 12);
    let g = y - ((FIX_0_344136 * cb + FIX_0_714136 * cr + FIX_SCALE / 2) >> 12);
    let b = y + ((FIX_1_772 * cb + FIX_SCALE / 2) >> 12);
    pack_rgb(clamp_u8(r), clamp_u8(g), clamp_u8(b))
}

/// Packs 8-bit channels into a straight-alpha `0xFFRRGGBB` word.
fn pack_rgb(r: u8, g: u8, b: u8) -> u32 {
    (0xFF << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
}

/// Clamps a signed channel value to `0..=255`.
fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

// ----------------------------------------------------------------------------
// IDCT
// ----------------------------------------------------------------------------

/// Separable inverse DCT over one dequantised 8x8 block using `f32` arithmetic
/// for full intermediate precision (matches libjpeg accuracy within its own
/// IDCT variant spread).
///
/// `coef` holds dequantised coefficients in natural order (index 0 is DC) and
/// `out` receives the level-shifted, clamped 64 samples in row-major order.
fn idct_block(coef: &[i32; 64], out: &mut [u8; 64]) {
    // Pass 1: ts[x][u] = sum_v A[x][v] * coef[v*8 + u]  (over vertical freq v)
    let mut ts = [[0f64; 8]; 8];
    for x in 0..8 {
        for u in 0..8 {
            let mut sum = 0f64;
            for v in 0..8 {
                sum += IDCT_BASIS[x][v] as f64 * (coef[v * 8 + u] as f64);
            }
            ts[x][u] = sum;
        }
    }
    // Pass 2: f[x][y] = (1/4) * sum_u A[y][u] * ts[x][u], then +128.
    for x in 0..8 {
        for y in 0..8 {
            let mut sum = 0f64;
            for u in 0..8 {
                sum += IDCT_BASIS[y][u] as f64 * ts[x][u];
            }
            let sample = (sum / 4.0) + 128.0;
            let rounded = if sample >= 0.0 {
                (sample + 0.5) as i32
            } else {
                -((-sample + 0.5) as i32)
            };
            out[x * 8 + y] = clamp_u8(rounded);
        }
    }
}

// ----------------------------------------------------------------------------
// Decoder
// ----------------------------------------------------------------------------

/// A decoded component plane: `width * height` samples padded to a multiple of
/// 8 in both axes, stored row-major with `stride` bytes per row.
struct Plane {
    data: Vec<u8>,
    width: usize,
    height: usize,
    stride: usize,
}

impl Plane {
    /// Allocates a plane covering `width * height` samples of a component whose
    /// sampling factors are `h`, `v` inside an `hmax` * `vmax` MCU.
    fn new(img_w: usize, img_h: usize, h: u8, v: u8, hmax: u8, vmax: u8) -> Self {
        // Ceiling division so every output pixel maps to a valid sample:
        // `sample_x(img_w - 1, h, hmax)` must be `< width`.
        let width = (img_w * usize::from(h) + usize::from(hmax) - 1) / usize::from(hmax);
        let height = (img_h * usize::from(v) + usize::from(vmax) - 1) / usize::from(vmax);
        let stride = (width + 7) & !7;
        let rows = (height + 7) & !7;
        Self {
            data: vec![0u8; stride * rows],
            width,
            height,
            stride,
        }
    }

    /// Returns the sample index for output pixel column `x` (integer division
    /// gives nearest-neighbour upsampling).
    fn sample_x(x: usize, h: u8, hmax: u8) -> usize {
        x * usize::from(h) / usize::from(hmax)
    }

    /// Returns the sample row for output pixel row `y`.
    fn sample_y(y: usize, v: u8, vmax: u8) -> usize {
        y * usize::from(v) / usize::from(vmax)
    }

    #[inline]
    fn at(&self, x: usize, y: usize) -> u8 {
        self.data[y * self.stride + x]
    }
}

/// Per-component frame information.
#[derive(Clone, Copy)]
struct CompInfo {
    id: u8,
    h: u8,
    v: u8,
    tq: usize,
    pred: i32,
}

/// Parsed SOF parameters plus the tables referenced by the frame.
struct Frame {
    comps: [CompInfo; 3],
    nf: usize,
    width: usize,
    height: usize,
    hmax: u8,
    vmax: u8,
    restart_interval: u32,
    rgb_direct: bool,
}

impl Frame {
    /// Number of MCU columns and rows in the padded MCU grid.
    fn mcu_cols_rows(&self) -> (usize, usize) {
        let mw = 8 * usize::from(self.hmax);
        let mh = 8 * usize::from(self.vmax);
        ((self.width + mw - 1) / mw, (self.height + mh - 1) / mh)
    }
}

/// One component entry inside a scan.
struct ScanComp {
    cidx: usize,
    dc_tbl: usize,
    ac_tbl: usize,
}

/// A parsed header followed by the entropy-coded scan.
struct Decoder<'a> {
    data: &'a [u8],
    pos: usize,
    dqt: [Option<[u32; 64]>; 4],
    dc_huff: [Option<HuffTable>; 4],
    ac_huff: [Option<HuffTable>; 4],
    frame: Option<Frame>,
    planes: Option<Vec<Plane>>,
    scan_comps: [ScanComp; 3],
    ns: usize,
}

impl<'a> Decoder<'a> {
    fn new(data: &'a [u8]) -> Result<Self, ImageError> {
        if data.len() < 2 {
            return Err(ImageError::NotRecognised);
        }
        // data[0..2] is SOI, consumed by is_jpeg's guarantee.
        Ok(Self {
            data,
            pos: 2,
            dqt: [None, None, None, None],
            dc_huff: [None, None, None, None],
            ac_huff: [None, None, None, None],
            frame: None,
            planes: None,
            scan_comps: [
                ScanComp {
                    cidx: 0,
                    dc_tbl: 0,
                    ac_tbl: 0,
                },
                ScanComp {
                    cidx: 0,
                    dc_tbl: 0,
                    ac_tbl: 0,
                },
                ScanComp {
                    cidx: 0,
                    dc_tbl: 0,
                    ac_tbl: 0,
                },
            ],
            ns: 0,
        })
    }

    // -- low-level byte helpers -------------------------------------------

    fn byte(&self, i: usize) -> Option<u8> {
        self.data.get(i).copied()
    }

    fn u16(&self, i: usize) -> Option<u16> {
        Some(u16::from_be_bytes([self.byte(i)?, self.byte(i + 1)?]))
    }

    fn segment(&mut self) -> Result<(&'a [u8], u8), ImageError> {
        let len = self.u16(self.pos).ok_or(ImageError::Truncated)?;
        self.pos += 2;
        if len < 2 {
            return Err(ImageError::Corrupt("zero-length segment"));
        }
        let n = usize::from(len) - 2;
        let payload = self
            .data
            .get(self.pos..self.pos + n)
            .ok_or(ImageError::Truncated)?;
        self.pos += n;
        Ok((payload, MARKER_DQT)) // marker unused by callers
    }

    fn skip_segment(&mut self) -> Result<(), ImageError> {
        let len = self.u16(self.pos).ok_or(ImageError::Truncated)?;
        self.pos += 2;
        if len < 2 {
            return Err(ImageError::Corrupt("zero-length segment"));
        }
        let n = usize::from(len) - 2;
        if self.pos + n > self.data.len() {
            return Err(ImageError::Truncated);
        }
        self.pos += n;
        Ok(())
    }

    // -- header parsing ---------------------------------------------------

    /// Parses markers up to and including SOS, leaving [`Decoder::pos`] at the
    /// first entropy byte.
    fn parse_headers(&mut self) -> Result<(), ImageError> {
        loop {
            while self.byte(self.pos) == Some(0xFF) {
                self.pos += 1;
            }
            let marker = self.byte(self.pos).ok_or(ImageError::Truncated)?;
            self.pos += 1;
            match marker {
                MARKER_SOI => {}
                MARKER_SOF0 | MARKER_SOF1 => {
                    let frame = self.parse_sof(marker)?;
                    self.alloc_planes(&frame);
                    self.frame = Some(frame);
                }
                0xC2 => return Err(ImageError::Unsupported("progressive JPEG")),
                0xC3 | 0xC5..=MARKER_SOF_MAX => {
                    return Err(ImageError::Unsupported("unsupported SOF marker"));
                }
                MARKER_DQT => self.parse_dqt()?,
                MARKER_DHT => self.parse_dht()?,
                MARKER_DRI => self.parse_dri()?,
                MARKER_SOS => return self.parse_sos(),
                0xDC => return Err(ImageError::Unsupported("DNL marker")),
                0xD0..=0xD7 => return Err(ImageError::Corrupt("stray restart marker")),
                MARKER_EOI => return Err(ImageError::Truncated),
                0xE0..=0xEF | 0xFE => self.skip_segment()?,
                _ => return Err(ImageError::Corrupt("unknown marker")),
            }
        }
    }

    /// Reads a segment length and returns its payload plus its end offset.
    fn read_payload(&mut self) -> Result<(&'a [u8], usize), ImageError> {
        let len = self.u16(self.pos).ok_or(ImageError::Truncated)?;
        if len < 2 {
            return Err(ImageError::Corrupt("zero-length segment"));
        }
        let n = usize::from(len) - 2;
        let start = self.pos + 2;
        let end = start + n;
        let payload = self.data.get(start..end).ok_or(ImageError::Truncated)?;
        self.pos = end;
        Ok((payload, end))
    }

    fn parse_dqt(&mut self) -> Result<(), ImageError> {
        let (payload, _) = self.read_payload()?;
        let mut i = 0;
        while i < payload.len() {
            let tq = (payload[i] & 0x0F) as usize;
            let pq = payload[i] >> 4;
            i += 1;
            if tq >= 4 {
                return Err(ImageError::Corrupt("bad quantisation table id"));
            }
            let bytes = if pq == 0 {
                1
            } else if pq == 1 {
                2
            } else {
                return Err(ImageError::Unsupported(
                    "unsupported quantisation precision",
                ));
            };
            if i + 64 * bytes > payload.len() {
                return Err(ImageError::Corrupt("short quantisation table"));
            }
            let mut table = [0u32; 64];
            for z in 0..64 {
                let v = if bytes == 1 {
                    u32::from(payload[i])
                } else {
                    u32::from(u16::from_be_bytes([payload[i], payload[i + 1]]))
                };
                i += bytes;
                table[ZIGZAG[z]] = v;
            }
            self.dqt[tq] = Some(table);
        }
        Ok(())
    }

    fn parse_dht(&mut self) -> Result<(), ImageError> {
        let (payload, _) = self.read_payload()?;
        let mut i = 0;
        while i < payload.len() {
            let tc = payload[i] >> 4;
            let th = (payload[i] & 0x0F) as usize;
            i += 1;
            if th >= 4 {
                return Err(ImageError::Corrupt("bad Huffman table id"));
            }
            if i + 16 > payload.len() {
                return Err(ImageError::Corrupt("short Huffman table"));
            }
            let mut bits = [0u8; 17];
            let mut count = 0usize;
            for length in 1..=16 {
                bits[length] = payload[i];
                count += usize::from(payload[i]);
                i += 1;
            }
            if i + count > payload.len() {
                return Err(ImageError::Corrupt("short Huffman table symbols"));
            }
            let table = HuffTable::build(&bits, &payload[i..i + count])?;
            i += count;
            match tc {
                0 => self.dc_huff[th] = Some(table),
                1 => self.ac_huff[th] = Some(table),
                _ => return Err(ImageError::Corrupt("bad Huffman table class")),
            }
        }
        Ok(())
    }

    fn parse_sof(&mut self, _marker: u8) -> Result<Frame, ImageError> {
        let (payload, _) = self.read_payload()?;
        let (width, height, nf) = read_frame_header(&payload)?;
        if payload.len() != 6 + 3 * nf {
            return Err(ImageError::Corrupt("SOF length does not match Nf"));
        }
        if check_dimensions(width as u32, height as u32).is_err() {
            return Err(ImageError::TooLarge);
        }
        let (comps, hmax, vmax) = read_component_specs(&payload, nf)?;
        Ok(Frame {
            comps,
            nf,
            width,
            height,
            hmax,
            vmax,
            restart_interval: 0,
            rgb_direct: adobe_app14_is_rgb(self.data),
        })
    }

    fn parse_dri(&mut self) -> Result<(), ImageError> {
        let (payload, _) = self.read_payload()?;
        if payload.len() != 2 {
            return Err(ImageError::Corrupt("DRI length"));
        }
        let interval = u32::from(u16::from_be_bytes([payload[0], payload[1]]));
        if let Some(frame) = self.frame.as_mut() {
            frame.restart_interval = interval;
        }
        Ok(())
    }

    fn parse_sos(&mut self) -> Result<(), ImageError> {
        let (payload, _) = self.read_payload()?;
        if payload.is_empty() {
            return Err(ImageError::Corrupt("empty SOS segment"));
        }
        let ns = payload[0] as usize;
        if ns == 0 || ns > 3 {
            return Err(ImageError::Corrupt("invalid scan component count"));
        }
        if payload.len() != 1 + 2 * ns + 3 {
            return Err(ImageError::Corrupt("SOS length does not match Ns"));
        }
        let frame = self
            .frame
            .as_ref()
            .ok_or(ImageError::Corrupt("SOS before SOF"))?;
        if ns != frame.nf {
            return Err(ImageError::Unsupported(
                "only single-scan files are supported",
            ));
        }
        for (si, sc) in self.scan_comps.iter_mut().enumerate().take(ns) {
            let cidx = read_scan_component(&payload, si, frame)?;
            let base = 1 + 2 * si;
            let tdta = payload[base + 1];
            sc.cidx = cidx;
            sc.dc_tbl = (tdta >> 4) as usize;
            sc.ac_tbl = (tdta & 0x0F) as usize;
        }
        validate_spectral_selection(&payload)?;
        self.ns = ns;
        Ok(())
    }

    // -- geometry ---------------------------------------------------------

    fn alloc_planes(&mut self, frame: &Frame) {
        let planes = (0..frame.nf)
            .map(|ci| {
                let c = &frame.comps[ci];
                Plane::new(frame.width, frame.height, c.h, c.v, frame.hmax, frame.vmax)
            })
            .collect();
        self.planes = Some(planes);
    }

    // -- entropy decoding -------------------------------------------------

    fn decode_image(&mut self) -> Result<Image, ImageError> {
        let frame = self
            .frame
            .take()
            .ok_or(ImageError::Corrupt("no frame decoded"))?;
        let mut planes = self
            .planes
            .take()
            .ok_or(ImageError::Corrupt("no planes allocated"))?;
        let mut br = BitReader::new(&self.data[self.pos..]);
        if frame.nf == 1 {
            self.decode_grey(&frame, &mut planes, &mut br)?;
        } else {
            self.decode_interleaved(&frame, &mut planes, &mut br)?;
        }
        Ok(self.assemble(&frame, planes))
    }

    /// Non-interleaved single-component scan: one 8x8 block per MCU.
    fn decode_grey(
        &mut self,
        frame: &Frame,
        planes: &mut [Plane],
        br: &mut BitReader<'_>,
    ) -> Result<(), ImageError> {
        let q = self.dqt[frame.comps[0].tq]
            .as_ref()
            .ok_or(ImageError::Corrupt("luma quantisation table missing"))?;
        let dc_tbl = self.dc_huff[self.scan_comps[0].dc_tbl]
            .as_ref()
            .ok_or(ImageError::Corrupt("DC Huffman table missing"))?;
        let ac_tbl = self.ac_huff[self.scan_comps[0].ac_tbl]
            .as_ref()
            .ok_or(ImageError::Corrupt("AC Huffman table missing"))?;

        let block_cols = planes[0].stride / 8;
        let block_rows = planes[0].height.div_ceil(8);
        let plane = &mut planes[0];
        let mut pred = 0i32;
        let mut coef = [0i32; 64];
        let mut block = [0u8; 64];
        let interval = frame.restart_interval;
        let mcu_seq = 0usize;

        for by in 0..block_rows {
            for bx in 0..block_cols {
                if interval > 0 && mcu_seq != 0 && mcu_seq % interval as usize == 0 {
                    if !read_restart(br, interval)? {
                        return Err(ImageError::Truncated);
                    }
                    pred = 0;
                }
                decode_block(br, dc_tbl, ac_tbl, q, &mut coef, &mut pred)?;
                idct_block(&coef, &mut block);
                write_block(plane, bx * 8, by * 8, &block)?;
            }
        }
        Ok(())
    }

    /// Interleaved multi-component scan: every component contributes h*v blocks.
    fn decode_interleaved(
        &mut self,
        frame: &Frame,
        planes: &mut [Plane],
        br: &mut BitReader<'_>,
    ) -> Result<(), ImageError> {
        let (mcu_cols, mcu_rows) = frame.mcu_cols_rows();
        let interval = frame.restart_interval;
        let mut preds = [0i32; 3];
        let mut coef = [0i32; 64];
        let mut block = [0u8; 64];
        let mut mcu_index = 0usize;

        for my in 0..mcu_rows {
            for mx in 0..mcu_cols {
                handle_restart_interval(br, interval, mcu_index, &mut preds)?;
                decode_mcu(
                    self, frame, planes, br, interval, &mut preds, &mut coef, &mut block, mx, my,
                )?;
                mcu_index += 1;
            }
        }
        Ok(())
    }

    // -- output ------------------------------------------------------------

    /// Upsamples the component planes and converts to `0xFFRRGGBB`.
    fn assemble(&self, frame: &Frame, planes: Vec<Plane>) -> Image {
        let mut pixels = vec![0u32; frame.width * frame.height];
        for y in 0..frame.height {
            assemble_row(frame, &planes, y, &mut pixels);
        }
        Image {
            width: frame.width as u32,
            height: frame.height as u32,
            pixels,
        }
    }
}

/// Parses the fixed SOF header fields: precision, dimensions, component count.
fn read_frame_header(payload: &[u8]) -> Result<(usize, usize, usize), ImageError> {
    if payload.len() < 6 {
        return Err(ImageError::Corrupt("short SOF segment"));
    }
    if payload[0] != 8 {
        return Err(ImageError::Unsupported("only 8-bit precision is supported"));
    }
    let height = usize::from(u16::from_be_bytes([payload[1], payload[2]]));
    let width = usize::from(u16::from_be_bytes([payload[3], payload[4]]));
    let nf = payload[5] as usize;
    if nf == 0 || nf > 3 {
        return Err(ImageError::Unsupported("component count unsupported"));
    }
    Ok((width, height, nf))
}

/// Reads and validates each component's ID, sampling factors, and quant table id.
fn read_component_specs(payload: &[u8], nf: usize) -> Result<([CompInfo; 3], u8, u8), ImageError> {
    let mut comps = [CompInfo {
        id: 0,
        h: 0,
        v: 0,
        tq: 0,
        pred: 0,
    }; 3];
    let mut hmax = 1u8;
    let mut vmax = 1u8;
    for (ci, comp) in comps.iter_mut().enumerate().take(nf) {
        let base = 6 + 3 * ci;
        let id = payload[base];
        let h = payload[base + 1] >> 4;
        let v = payload[base + 1] & 0x0F;
        let tq = (payload[base + 2] & 0x0F) as usize;
        if h == 0 || h > 2 || v == 0 || v > 2 {
            return Err(ImageError::Unsupported("sampling factor greater than 2"));
        }
        if tq >= 4 {
            return Err(ImageError::Corrupt("bad quantisation table id"));
        }
        hmax = hmax.max(h);
        vmax = vmax.max(v);
        comp.id = id;
        comp.h = h;
        comp.v = v;
        comp.tq = tq;
    }
    Ok((comps, hmax, vmax))
}

/// Reads one scan component: finds its frame index and validates table IDs.
fn read_scan_component(payload: &[u8], si: usize, frame: &Frame) -> Result<usize, ImageError> {
    let base = 1 + 2 * si;
    let id = payload[base];
    let tdta = payload[base + 1];
    let dc_tbl = (tdta >> 4) as usize;
    let ac_tbl = (tdta & 0x0F) as usize;
    if dc_tbl >= 4 || ac_tbl >= 4 {
        return Err(ImageError::Corrupt("Huffman table id out of range"));
    }
    let cidx = frame.comps[..frame.nf]
        .iter()
        .position(|c| c.id == id)
        .ok_or(ImageError::Corrupt("scan component not in frame"))?;
    Ok(cidx)
}

/// Validates that the scan uses baseline spectral selection (Ss=0, Se=63, Ah=Al=0).
fn validate_spectral_selection(payload: &[u8]) -> Result<(), ImageError> {
    if payload[payload.len() - 3] != 0
        || payload[payload.len() - 2] != 63
        || payload[payload.len() - 1] != 0
    {
        return Err(ImageError::Unsupported(
            "spectral selection is not baseline",
        ));
    }
    Ok(())
}

/// Fills one row of the output pixel buffer.
fn assemble_row(frame: &Frame, planes: &[Plane], y: usize, pixels: &mut [u32]) {
    let row_base = y * frame.width;
    for x in 0..frame.width {
        let idx = row_base + x;
        pixels[idx] = pixel_value(frame, planes, x, y);
    }
}

/// Computes the `0xFFRRGGBB` pixel value at `(x, y)` from the decoded planes.
fn pixel_value(frame: &Frame, planes: &[Plane], x: usize, y: usize) -> u32 {
    if frame.nf == 1 {
        return pixel_grey(frame, planes, x, y);
    }
    if frame.rgb_direct {
        return pixel_rgb_direct(frame, planes, x, y);
    }
    pixel_ycbcr(frame, planes, x, y)
}

/// Grey pixel: replicate the single component into R, G, B.
fn pixel_grey(frame: &Frame, planes: &[Plane], x: usize, y: usize) -> u32 {
    let c = &frame.comps[0];
    let y8 = planes[0].at(
        Plane::sample_x(x, c.h, frame.hmax),
        Plane::sample_y(y, c.v, frame.vmax),
    );
    let g = u32::from(y8);
    (0xFF << 24) | (g << 16) | (g << 8) | g
}

/// RGB-direct pixel: pack the three components directly.
fn pixel_rgb_direct(frame: &Frame, planes: &[Plane], x: usize, y: usize) -> u32 {
    let r = &frame.comps[0];
    let g = &frame.comps[1];
    let b = &frame.comps[2];
    pack_rgb(
        planes[0].at(
            Plane::sample_x(x, r.h, frame.hmax),
            Plane::sample_y(y, r.v, frame.vmax),
        ),
        planes[1].at(
            Plane::sample_x(x, g.h, frame.hmax),
            Plane::sample_y(y, g.v, frame.vmax),
        ),
        planes[2].at(
            Plane::sample_x(x, b.h, frame.hmax),
            Plane::sample_y(y, b.v, frame.vmax),
        ),
    )
}

/// YCbCr pixel: convert via the standard matrix.
fn pixel_ycbcr(frame: &Frame, planes: &[Plane], x: usize, y: usize) -> u32 {
    let yc = &frame.comps[0];
    let cb = &frame.comps[1];
    let cr = &frame.comps[2];
    ycbcr_to_rgb(
        planes[0].at(
            Plane::sample_x(x, yc.h, frame.hmax),
            Plane::sample_y(y, yc.v, frame.vmax),
        ),
        planes[1].at(
            Plane::sample_x(x, cb.h, frame.hmax),
            Plane::sample_y(y, cb.v, frame.vmax),
        ),
        planes[2].at(
            Plane::sample_x(x, cr.h, frame.hmax),
            Plane::sample_y(y, cr.v, frame.vmax),
        ),
    )
}

/// Reads a restart marker when `mcu_index` is on a restart boundary.
fn handle_restart_interval(
    br: &mut BitReader<'_>,
    interval: u32,
    mcu_index: usize,
    preds: &mut [i32; 3],
) -> Result<(), ImageError> {
    if interval > 0 && mcu_index > 0 && mcu_index % interval as usize == 0 {
        if !read_restart(br, interval)? {
            return Err(ImageError::Truncated);
        }
        *preds = [0i32; 3];
    }
    Ok(())
}

/// Decodes one MCU: all components' blocks for this MCU position.
fn decode_mcu(
    dec: &Decoder<'_>,
    frame: &Frame,
    planes: &mut [Plane],
    br: &mut BitReader<'_>,
    interval: u32,
    preds: &mut [i32; 3],
    coef: &mut [i32; 64],
    block: &mut [u8; 64],
    mx: usize,
    my: usize,
) -> Result<(), ImageError> {
    for si in 0..dec.ns {
        decode_component_blocks(
            dec, frame, planes, br, interval, si, preds, coef, block, mx, my,
        )?;
    }
    Ok(())
}

/// Decodes all blocks for one scan component within one MCU position.
fn decode_component_blocks(
    dec: &Decoder<'_>,
    frame: &Frame,
    planes: &mut [Plane],
    br: &mut BitReader<'_>,
    interval: u32,
    si: usize,
    preds: &mut [i32; 3],
    coef: &mut [i32; 64],
    block: &mut [u8; 64],
    mx: usize,
    my: usize,
) -> Result<(), ImageError> {
    let sc = &dec.scan_comps[si];
    let comp = &frame.comps[sc.cidx];
    let (q, dc_tbl, ac_tbl) = component_tables(dec, frame, sc)?;
    let plane = &mut planes[sc.cidx];
    for by in 0..usize::from(comp.v) {
        for bx in 0..usize::from(comp.h) {
            decode_block_with_restart(br, dc_tbl, ac_tbl, q, coef, preds, sc.cidx, interval)?;
            idct_block(coef, block);
            let px = mx * usize::from(comp.h) * 8 + bx * 8;
            let py = my * usize::from(comp.v) * 8 + by * 8;
            write_block(plane, px, py, block)?;
        }
    }
    Ok(())
}

/// Decodes one block; if `refill` hits a restart marker mid-stream, reads it,
/// resets predictors, and retries.
fn decode_block_with_restart(
    br: &mut BitReader<'_>,
    dc_tbl: &HuffTable,
    ac_tbl: &HuffTable,
    q: &[u32; 64],
    coef: &mut [i32; 64],
    preds: &mut [i32; 3],
    ci: usize,
    interval: u32,
) -> Result<(), ImageError> {
    match decode_block(br, dc_tbl, ac_tbl, q, coef, &mut preds[ci]) {
        Ok(()) => Ok(()),
        Err(ImageError::Truncated) if br.stopped => {
            if read_restart(br, interval)? {
                *preds = [0i32; 3];
                decode_block(br, dc_tbl, ac_tbl, q, coef, &mut preds[ci])
            } else {
                Err(ImageError::Truncated)
            }
        }
        Err(e) => Err(e),
    }
}

/// Fetches the quantisation and Huffman tables for one scan component.
fn component_tables<'a>(
    dec: &'a Decoder<'a>,
    frame: &Frame,
    sc: &ScanComp,
) -> Result<(&'a [u32; 64], &'a HuffTable, &'a HuffTable), ImageError> {
    let comp = &frame.comps[sc.cidx];
    let q = dec.dqt[comp.tq]
        .as_ref()
        .ok_or(ImageError::Corrupt("quantisation table missing"))?;
    let dc_tbl = dec.dc_huff[sc.dc_tbl]
        .as_ref()
        .ok_or(ImageError::Corrupt("DC Huffman table missing"))?;
    let ac_tbl = dec.ac_huff[sc.ac_tbl]
        .as_ref()
        .ok_or(ImageError::Corrupt("AC Huffman table missing"))?;
    Ok((q, dc_tbl, ac_tbl))
}

/// Decodes one 8x8 block of coefficients, dequantising into `coef`.
///
/// The DC predictor `pred` carries across blocks and is zeroed at every
/// restart interval by the caller.
fn decode_block(
    br: &mut BitReader<'_>,
    dc_tbl: &HuffTable,
    ac_tbl: &HuffTable,
    q: &[u32; 64],
    coef: &mut [i32; 64],
    pred: &mut i32,
) -> Result<(), ImageError> {
    coef.fill(0);
    decode_dc(br, dc_tbl, q, pred, coef)?;
    decode_ac(br, ac_tbl, q, coef)?;
    Ok(())
}

/// Decodes the DC coefficient of one block, updating the predictor `pred`.
fn decode_dc(
    br: &mut BitReader<'_>,
    dc_tbl: &HuffTable,
    q: &[u32; 64],
    pred: &mut i32,
    coef: &mut [i32; 64],
) -> Result<(), ImageError> {
    let t = u32::from(dc_tbl.decode(br)?);
    if t > 15 {
        return Err(ImageError::Corrupt("DC category out of range"));
    }
    let diff = if t == 0 {
        0
    } else {
        extend(br.get_bits(t)?, t)
    };
    *pred = pred.saturating_add(diff);
    coef[0] = (*pred).saturating_mul(i32::try_from(q[0]).unwrap_or(i32::MAX));
    Ok(())
}

/// Decodes the AC coefficients of one block into `coef`, starting at index 1.
fn decode_ac(
    br: &mut BitReader<'_>,
    ac_tbl: &HuffTable,
    q: &[u32; 64],
    coef: &mut [i32; 64],
) -> Result<(), ImageError> {
    let mut k = 1usize;
    while k < 64 {
        let rs = u32::from(ac_tbl.decode(br)?);
        let run = rs >> 4;
        let size = rs & 0x0F;
        if size == 0 {
            if run != 15 {
                break; // EOB
            }
            k += 16; // ZRL
            continue;
        }
        k += run as usize;
        if k > 63 {
            return Err(ImageError::Corrupt("coefficient index past 63"));
        }
        let natural = ZIGZAG[k];
        coef[natural] = extend(br.get_bits(size)?, size)
            .saturating_mul(i32::try_from(q[natural]).unwrap_or(i32::MAX));
        k += 1;
    }
    Ok(())
}

/// JPEG "receive-extend": converts a magnitude/sign bit field to a signed
/// value with the standard low-end extension.
fn extend(v: u32, size: u32) -> i32 {
    if v < (1 << (size - 1)) {
        (v as i32) - ((1i32 << size) - 1)
    } else {
        v as i32
    }
}

/// Writes one 8x8 block at `(x, y)`, clipping MCU padding to the plane bounds.
fn write_block(plane: &mut Plane, x: usize, y: usize, block: &[u8; 64]) -> Result<(), ImageError> {
    for r in 0..8 {
        let py = y + r;
        if py >= plane.height {
            break;
        }
        let row = py * plane.stride;
        let src = r * 8;
        for c in 0..8 {
            let px = x + c;
            if px >= plane.width {
                break;
            }
            plane.data[row + px] = block[src + c];
        }
    }
    Ok(())
}

/// True when `marker` is one of the restart markers RST0..RST7.
fn is_format_is_rst(marker: u8) -> bool {
    (0xD0..=0xD7).contains(&marker)
}

/// Attempts to consume the restart marker that ends an interval.
///
/// Returns `Ok(false)` when the entropy stream ended cleanly (EOI or a
/// non-restart marker) before the expected number of MCUs was decoded.
fn read_restart(br: &mut BitReader<'_>, _interval: u32) -> Result<bool, ImageError> {
    br.align();
    let marker = br.read_marker()?;
    if !is_format_is_rst(marker) {
        return Ok(false);
    }
    br.align();
    Ok(true)
}

/// True when an Adobe APP14 segment declares its three components are already
/// RGB (transform 0), in which case no YCbCr conversion is applied.
fn adobe_app14_is_rgb(data: &[u8]) -> bool {
    let mut i = 2usize;
    while i + 1 < data.len() {
        let marker = data[i];
        if marker != 0xFF {
            i += 1;
            continue;
        }
        let code = data[i + 1];
        i += 2;
        let len = match (data.get(i).copied(), data.get(i + 1).copied()) {
            (Some(a), Some(b)) => usize::from(u16::from_be_bytes([a, b])),
            _ => return false,
        };
        if code == 0xEE {
            let payload = match data.get(i + 2..i + len) {
                Some(p) => p,
                None => return false,
            };
            if payload.starts_with(b"Adobe") && payload.len() >= 11 && payload[10] == 0 {
                return true;
            }
        }
        i += len;
    }
    false
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! jpg {
        ($name:ident) => {
            include_bytes!(concat!(
                "../../../tests/fixtures/jpeg/",
                stringify!($name),
                ".jpg"
            ))
        };
    }

    macro_rules! argb {
        ($name:ident) => {
            include_bytes!(concat!(
                "../../../tests/fixtures/jpeg/",
                stringify!($name),
                ".argb"
            ))
        };
    }

    fn want_pixels(bytes: &[u8]) -> Vec<u32> {
        bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    }

    fn channel_max_diff(a: u32, b: u32) -> u32 {
        [0u32, 8, 16]
            .into_iter()
            .map(|s| ((a >> s) & 0xFF).abs_diff((b >> s) & 0xFF))
            .max()
            .unwrap_or(0)
    }

    fn check_fixture(tag: &str, img: &Image, want: &[u32], tol: u8) {
        assert_eq!(img.pixels.len(), want.len(), "{tag}: pixel count mismatch");
        assert_eq!(
            img.width as usize * img.height as usize,
            want.len(),
            "{tag}: dimensions mismatch"
        );
        let mut max = 0u32;
        for (g, w) in img.pixels.iter().zip(want) {
            let d = channel_max_diff(*g, *w);
            max = max.max(d);
        }
        assert!(
            max <= u32::from(tol),
            "{tag}: max channel diff {max} > tolerance {tol}"
        );
    }

    macro_rules! fixture_test {
        ($name:ident, $file:ident, $tol:expr) => {
            #[test]
            fn $name() {
                let img = decode(jpg!($file)).expect(concat!("decode ", stringify!($file)));
                let want = want_pixels(argb!($file));
                check_fixture(stringify!($file), &img, &want, $tol);
            }
        };
    }

    fixture_test!(grey_16x16, grey_16x16, 6);
    fixture_test!(grey_1x9, grey_1x9, 6);
    fixture_test!(grey_9x1, grey_9x1, 6);
    fixture_test!(grey_q60_16x16, grey_q60_16x16, 8);
    fixture_test!(ycbcr444_16x16, ycbcr444_16x16, 10);
    fixture_test!(ycbcr444_optimized_20x20, ycbcr444_optimized_20x20, 10);
    fixture_test!(ycbcr422_16x16, ycbcr422_16x16, 25);
    fixture_test!(ycbcr422_big_33x19, ycbcr422_big_33x19, 25);
    fixture_test!(ycbcr420_16x16, ycbcr420_16x16, 25);
    fixture_test!(ycbcr420_rst_16x16, ycbcr420_rst_16x16, 25);
    fixture_test!(ycbcr420_rstodd_23x17, ycbcr420_rstodd_23x17, 25);

    #[test]
    fn is_jpeg_recognises_soi() {
        assert!(is_jpeg(&[0xFF, 0xD8, 0xFF]));
        assert!(!is_jpeg(&[0xFF, 0xD8]));
        assert!(!is_jpeg(&[0xFF, 0xD9]));
        assert!(!is_jpeg(b"GIF89a"));
        assert!(!is_jpeg(&[]));
    }

    #[test]
    fn rejects_no_soi_and_truncated() {
        assert_eq!(decode(&[0x00, 0x01, 0x02]), Err(ImageError::NotRecognised));
        assert_eq!(decode(&[0xFF, 0xD8, 0xFF]), Err(ImageError::Truncated));
    }

    #[test]
    fn huffman_single_bit_symbol() {
        let mut bits = [0u8; 17];
        bits[1] = 1; // one symbol with a 1-bit code
        let vals = [5u8];
        let tbl = HuffTable::build(&bits, &vals).expect("build table");
        let mut br = BitReader::new(&[0xFFu8]);
        assert_eq!(tbl.decode(&mut br).expect("decode symbol"), 5);
    }

    #[test]
    fn idct_dc_only_is_uniform() {
        let mut coef = [0i32; 64];
        coef[0] = 16 * 8;
        let mut out = [0u8; 64];
        idct_block(&coef, &mut out);
        let first = out[0];
        assert!(out.iter().all(|&v| v == first));
        assert!(first <= 255);
    }

    #[test]
    fn colour_conversion_grey() {
        assert_eq!(ycbcr_to_rgb(128, 128, 128), pack_rgb(128, 128, 128));
        assert_eq!(ycbcr_to_rgb(255, 128, 128), 0xFF_FF_FF_FF);
        assert_eq!(ycbcr_to_rgb(0, 128, 128), 0xFF_00_00_00);
    }

    #[test]
    fn rejects_unsupported_sof2() {
        // SOF2 = progressive JPEG, must be Unsupported.
        let mut data = Vec::from([0xFF, 0xD8, 0xFF, 0xC2]);
        // SOF2 segment: length=8, precision=8, height=1, width=1, nf=1,
        // comp id=1 h=1 v=1 tq=0
        data.extend_from_slice(&[0x00, 0x08, 8, 0, 1, 0, 1, 1, 1, 0]);
        data.extend_from_slice(&[0xFF, 0xD9]); // EOI
        match decode(&data) {
            Err(ImageError::Unsupported(_)) => {}
            other => panic!("expected Unsupported, got {other:?}"),
        }
    }

    #[test]
    fn never_panics_on_mutations() {
        let base = jpg!(grey_16x16);
        let mut state: u64 = 0x1234_5678;
        for round in 0..64 {
            let mut m = base.to_vec();
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let pos = (state as usize) % m.len();
            match round % 3 {
                0 => m[pos] ^= 1 << (state % 8),
                1 => m.truncate(pos),
                _ => m[pos] = (state & 0xFF) as u8,
            }
            let _ = decode(&m);
        }
    }
}
