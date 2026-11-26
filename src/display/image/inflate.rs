//! zlib (RFC 1950) and raw DEFLATE (RFC 1951) decompression.

use super::ImageError;
use alloc::vec::Vec;

/// Maximum number of bytes a single inflate call will produce (256 MiB).
const MAX_INFLATE_BYTES: usize = 256 * 1024 * 1024;

/// Maximum DEFLATE window size (32 KiB).
const MAX_DISTANCE: usize = 32_768;

/// Fast lookup table size (9 bits).
const FAST_BITS: usize = 9;

/// Sentinel for "slow path" in fast table.
const FAST_SLOW: u32 = 0x8000_0000;

/// Sentinel for "invalid code" in fast table.
const FAST_INVALID: u32 = 0;

/// Huffman decode table (fast + slow).
struct HuffmanTable {
    /// Fast decode table: 512 entries.
    /// Entry = 0 (invalid) | (len << 16) | symbol  (len <= FAST_BITS)
    ///        | FAST_SLOW | (len << 16) | symbol   (len > FAST_BITS)
    fast: [u32; 1 << FAST_BITS],
    /// Canonical decode arrays for slow path.
    counts: [u16; 16],
    symbols: [u16; 288], // max 288 for lit/len
    max_sym: usize,
}

impl HuffmanTable {
    fn new() -> Self {
        Self {
            fast: [FAST_INVALID; 1 << FAST_BITS],
            counts: [0; 16],
            symbols: [0; 288],
            max_sym: 0,
        }
    }

    /// Builds the table from an array of code lengths (one per symbol).
    /// `lengths[i]` = code length for symbol i (0 = unused).
    fn build_from_lengths(&mut self, lengths: &[u8]) -> Result<(), ImageError> {
        self.counts = [0; 16];
        self.max_sym = 0;
        // Count codes per length.
        for &l in lengths {
            if l > 15 {
                return Err(ImageError::Corrupt("code length > 15"));
            }
            if l > 0 {
                self.counts[l as usize] += 1;
                self.max_sym = self.max_sym.max(lengths.len());
            }
        }
        // Build canonical codes.
        let mut symbols_written = 0usize;
        for len in 1..=15 {
            let count = self.counts[len] as usize;
            if count > 0 {
                // Collect symbols of this length in order.
                let mut syms_of_len = 0;
                for (sym, &l) in lengths.iter().enumerate() {
                    if usize::from(l) == len {
                        self.symbols[symbols_written] = sym as u16;
                        symbols_written += 1;
                        syms_of_len += 1;
                        if syms_of_len == count {
                            break;
                        }
                    }
                }
                if syms_of_len != count {
                    return Err(ImageError::Corrupt("symbol count mismatch"));
                }
            }
        }
        // Build fast table.
        self.fast = [FAST_INVALID; 1 << FAST_BITS];
        let mut code = 0u16;
        symbols_written = 0;
        for len in 1..=15 {
            let count = self.counts[len] as usize;
            for _ in 0..count {
                let sym = self.symbols[symbols_written];
                symbols_written += 1;
                // DEFLATE transmits Huffman codes MSB-first while the bit reader yields
                // LSB-first order, so the table is indexed by the reversed code.
                let rev = bit_reverse(u32::from(code), len as u32);
                if len <= FAST_BITS {
                    // Fast path: all peek values whose low `len` bits equal `rev` hit here.
                    let step = 1u32 << (FAST_BITS - len);
                    for suffix in 0..step {
                        let idx = (rev | (suffix << len)) as usize;
                        self.fast[idx] = ((len as u32) << 16) | u32::from(sym);
                    }
                } else {
                    // Slow path: the 9 visible bits are the code's low 9 bits, reversed.
                    let idx = (rev & ((1u32 << FAST_BITS) - 1)) as usize;
                    self.fast[idx] = FAST_SLOW | ((len as u32) << 16) | u32::from(sym);
                }
                code += 1;
            }
            code <<= 1;
        }
        Ok(())
    }

    /// Build fixed literal/length table (RFC 1951 section 3.2.6).
    fn fixed_litlen() -> Self {
        let mut t = Self::new();
        // RFC 1951 fixed codes. The bit reader yields LSB-first bit order while the
        // codes are transmitted MSB-first, so index each table slot by bit_reverse(code).
        // Symbols 0-143: length 8, codes 0x30..0xB0 (48..176)
        for sym in 0..=143u16 {
            let code = 0x30u32 + u32::from(sym);
            let rev = bit_reverse(code, 8);
            let step = 1u32 << (FAST_BITS - 8);
            for suffix in 0..step {
                let idx = (rev | (suffix << 8)) as usize;
                t.fast[idx] = (8u32 << 16) | u32::from(sym);
            }
        }
        // Symbols 144-255: length 9, codes 0x190..0x30F (400..783)
        for sym in 144..=255u16 {
            let code = 0x190u32 + u32::from(sym - 144);
            // Length 9 = FAST_BITS, exactly one entry.
            t.fast[bit_reverse(code, 9) as usize] = (9u32 << 16) | u32::from(sym);
        }
        // Symbols 256-279: length 7, codes 0x00..0x17 (0..23)
        for sym in 256..=279u16 {
            let code = u32::from(sym - 256);
            let rev = bit_reverse(code, 7);
            let step = 1u32 << (FAST_BITS - 7);
            for suffix in 0..step {
                let idx = (rev | (suffix << 7)) as usize;
                t.fast[idx] = (7u32 << 16) | u32::from(sym);
            }
        }
        // Symbols 280-287: length 8, codes 0xC0..0xC7 (192..199)
        for sym in 280..=287u16 {
            let code = 0xC0u32 + u32::from(sym - 280);
            let rev = bit_reverse(code, 8);
            let step = 1u32 << (FAST_BITS - 8);
            for suffix in 0..step {
                let idx = (rev | (suffix << 8)) as usize;
                t.fast[idx] = (8u32 << 16) | u32::from(sym);
            }
        }
        // Populate counts/symbols for slow path (not used for fixed but keep consistent).
        t.counts = [0; 16];
        t.counts[7] = 24; // 256-279
        t.counts[8] = 152; // 0-143 + 280-287 = 144+8=152
        t.counts[9] = 112; // 144-255
                           // Build symbols array in canonical order (by length then value).
        let mut sym_idx = 0;
        for sym in 256..=279 {
            t.symbols[sym_idx] = sym;
            sym_idx += 1;
        }
        for sym in 0..=143 {
            t.symbols[sym_idx] = sym;
            sym_idx += 1;
        }
        for sym in 280..=287 {
            t.symbols[sym_idx] = sym;
            sym_idx += 1;
        }
        for sym in 144..=255 {
            t.symbols[sym_idx] = sym;
            sym_idx += 1;
        }
        t.max_sym = 288;
        t
    }

    /// Build fixed distance table (all 5-bit codes for symbols 0..29).
    fn fixed_dist() -> Self {
        let mut t = Self::new();
        // Fixed distance codes: 5 bits, canonical codes 0..29. The reader is LSB-first
        // while codes are transmitted MSB-first, so index by the reversed code.
        for sym in 0..=29u16 {
            let code = u32::from(sym);
            let rev = bit_reverse(code, 5);
            let step = 1u32 << (FAST_BITS - 5);
            for suffix in 0..step {
                let idx = (rev | (suffix << 5)) as usize;
                t.fast[idx] = (5u32 << 16) | u32::from(sym);
            }
        }
        t.counts = [0; 16];
        t.counts[5] = 30;
        for sym in 0..=29 {
            t.symbols[sym as usize] = sym;
        }
        t.max_sym = 30;
        t
    }

    /// Decodes one symbol using fast table if possible, otherwise canonical decode.
    fn decode(&self, br: &mut BitReader) -> Result<u16, ImageError> {
        // Running out of input mid-symbol is an error; never treat a
        // zero-padded exhausted bit buffer as a valid code (that would loop
        // forever, since consume() on an empty buffer is a no-op).
        if br.is_exhausted() {
            return Err(ImageError::Truncated);
        }
        // Try fast path.
        let peek = br.peek(FAST_BITS as u32)?;
        let entry = self.fast[peek];
        if entry != FAST_INVALID {
            let len = (entry >> 16) as u32;
            if entry & FAST_SLOW != 0 {
                // Slow path: canonical decode using counts/symbols.
                return self.decode_slow(br);
            }
            // Fast path hit.
            br.consume(len);
            return Ok(entry as u16);
        }
        // Invalid code.
        Err(ImageError::Corrupt("invalid Huffman code"))
    }

    /// Canonical (slow) Huffman decode for LSB-first bit stream.
    fn decode_slow(&self, br: &mut BitReader) -> Result<u16, ImageError> {
        let mut code_lsb: u32 = 0;
        let mut first: u32 = 0;
        let mut index: u32 = 0;
        for len in 1..=15u32 {
            // Read one bit (LSB-first stream) and add it at position len-1.
            code_lsb |= (br.getbits(1)? as u32) << (len - 1);
            let count = self.counts[len as usize] as u32;
            // Convert LSB-first code to MSB-first canonical code for comparison.
            let code_msb = bit_reverse(code_lsb, len);
            if code_msb < first + count {
                let sym_idx = (index + (code_msb - first)) as usize;
                return Ok(self.symbols[sym_idx]);
            }
            index += count;
            first = (first + count) << 1;
        }
        Err(ImageError::Corrupt("invalid Huffman code (slow)"))
    }
}

/// Reverses the low `bits` bits of `value`.
const fn bit_reverse(mut value: u32, bits: u32) -> u32 {
    let mut rev = 0;
    let mut i = 0;
    while i < bits {
        rev = (rev << 1) | (value & 1);
        value >>= 1;
        i += 1;
    }
    rev
}

/// Bit reader with 64-bit buffer for fast decoding.
struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    bits: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            buf: 0,
            bits: 0,
        }
    }

    /// Returns the number of bits available in the buffer (may be < need).
    fn refill(&mut self, need: u32) -> bool {
        while self.bits < need && self.pos < self.data.len() {
            self.buf |= u64::from(self.data[self.pos]) << self.bits;
            self.pos += 1;
            self.bits += 8;
        }
        self.bits >= need
    }

    /// Peeks `n` bits (LSB-first, zero-padded if past end).
    fn peek(&mut self, n: u32) -> Result<usize, ImageError> {
        if n == 0 {
            return Ok(0);
        }
        self.refill(n);
        Ok((self.buf & ((1u64 << n) - 1)) as usize)
    }

    /// Consumes `n` bits from the buffer.
    fn consume(&mut self, n: u32) {
        if n >= self.bits {
            self.buf = 0;
            self.bits = 0;
        } else {
            self.buf >>= n;
            self.bits -= n;
        }
    }

    /// Reads exactly `n` bits (error if not enough data).
    fn getbits(&mut self, n: u32) -> Result<u32, ImageError> {
        if n == 0 {
            return Ok(0);
        }
        if !self.refill(n) {
            return Err(ImageError::Truncated);
        }
        let v = (self.buf & ((1u64 << n) - 1)) as u32;
        self.buf >>= n;
        self.bits -= n;
        Ok(v)
    }

    /// Drops only the 0-7 bits left in the current byte (RFC 1951 3.2.4).
    fn byte_align(&mut self) {
        self.consume(self.bits % 8);
    }

    /// Gives back whole buffered bytes so `pos` is the next unread input byte.
    /// Only valid when byte-aligned (call after `byte_align`).
    fn unread_buffered_bytes(&mut self) {
        self.pos -= (self.bits / 8) as usize;
        self.buf = 0;
        self.bits = 0;
    }

    /// Returns true if all input has been consumed.
    fn is_exhausted(&self) -> bool {
        self.pos >= self.data.len() && self.bits == 0
    }
}

/// Length base and extra bits for symbols 257..285.
const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];

/// Distance base and extra bits for symbols 0..29.
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// Decompresses raw DEFLATE data (no zlib header or trailer).
pub fn inflate(data: &[u8], size_hint: usize) -> Result<Vec<u8>, ImageError> {
    let cap = size_hint.min(MAX_INFLATE_BYTES);
    let mut out = Vec::with_capacity(cap);
    let mut br = BitReader::new(data);

    let mut fixed: Option<(HuffmanTable, HuffmanTable)> = None;

    loop {
        let bfinal = br.getbits(1)?;
        let btype = br.getbits(2)?;

        match btype {
            0 => {
                // Stored block.
                br.byte_align();
                let len = br.getbits(16)? as usize;
                let nlen = br.getbits(16)? as usize;
                if len != (!nlen & 0xFFFF) {
                    return Err(ImageError::Corrupt("LEN/NLEN mismatch"));
                }
                // Give back whole buffered bytes so `pos` is the true next
                // unread input byte (peek/read-ahead may have buffered bytes).
                br.unread_buffered_bytes();
                if br.pos + len > data.len() {
                    return Err(ImageError::Truncated);
                }
                // Check output size cap.
                if out.len() + len > MAX_INFLATE_BYTES {
                    return Err(ImageError::TooLarge);
                }
                out.extend_from_slice(&data[br.pos..br.pos + len]);
                br.pos += len;
            }
            1 => {
                // Fixed Huffman.
                let (litlen, dist) = fixed.get_or_insert_with(|| {
                    (HuffmanTable::fixed_litlen(), HuffmanTable::fixed_dist())
                });
                decode_huffman_block(&mut br, &mut out, litlen, dist)?;
            }
            2 => {
                // Dynamic Huffman.
                let (litlen, dist) = build_dynamic_tables(&mut br)?;
                decode_huffman_block(&mut br, &mut out, &litlen, &dist)?;
            }
            _ => return Err(ImageError::Corrupt("reserved block type")),
        }

        if bfinal == 1 {
            break;
        }
    }

    Ok(out)
}

/// Decodes a Huffman-compressed block (fixed or dynamic).
fn decode_huffman_block(
    br: &mut BitReader,
    out: &mut Vec<u8>,
    litlen: &HuffmanTable,
    dist: &HuffmanTable,
) -> Result<(), ImageError> {
    loop {
        let sym = litlen.decode(br)?;
        if sym < 256 {
            // Literal byte.
            if out.len() >= MAX_INFLATE_BYTES {
                return Err(ImageError::TooLarge);
            }
            out.push(sym as u8);
        } else if sym == 256 {
            // End of block.
            return Ok(());
        } else {
            // Length/distance pair.
            let len_sym = sym - 257;
            if len_sym >= LENGTH_BASE.len() as u16 {
                return Err(ImageError::Corrupt("invalid length symbol"));
            }
            let mut length = u32::from(LENGTH_BASE[len_sym as usize]);
            let extra_bits = LENGTH_EXTRA[len_sym as usize];
            if extra_bits > 0 {
                length += br.getbits(u32::from(extra_bits))?;
            }
            let d_sym = dist.decode(br)?;
            if d_sym >= 30 {
                return Err(ImageError::Corrupt("invalid distance symbol"));
            }
            let mut distance = u32::from(DIST_BASE[d_sym as usize]);
            let extra_bits = DIST_EXTRA[d_sym as usize];
            if extra_bits > 0 {
                distance += br.getbits(u32::from(extra_bits))?;
            }
            if distance as usize > MAX_DISTANCE || distance as usize > out.len() {
                return Err(ImageError::Corrupt(
                    "distance beyond output start or window",
                ));
            }
            if out.len() + length as usize > MAX_INFLATE_BYTES {
                return Err(ImageError::TooLarge);
            }
            // Copy `length` bytes from `distance` back.
            let src = out.len() - distance as usize;
            for i in 0..length as usize {
                out.push(out[src + i]);
            }
        }
    }
}

/// Builds dynamic Huffman tables from the bit stream.
fn build_dynamic_tables(br: &mut BitReader) -> Result<(HuffmanTable, HuffmanTable), ImageError> {
    let hlit = br.getbits(5)? + 257;
    let hdist = br.getbits(5)? + 1;
    let hclen = br.getbits(4)? + 4;

    // Code length order (RFC 1951).
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];

    let mut cl_lengths = [0u8; 19];
    for i in 0..hclen {
        let len = br.getbits(3)? as u8;
        cl_lengths[CL_ORDER[i as usize]] = len;
    }

    // Build code-length Huffman table.
    let mut cl_table = HuffmanTable::new();
    cl_table.max_sym = 19;
    cl_table.build_from_lengths(&cl_lengths)?;

    // Decode litlen and dist code lengths.
    let total_codes = hlit + hdist;
    let mut lengths = core::iter::repeat_n(0u8, total_codes as usize).collect::<Vec<u8>>();
    let mut i: usize = 0;
    while i < total_codes as usize {
        let sym = cl_table.decode(br)? as usize;
        match sym {
            0..=15 => {
                lengths[i] = sym as u8;
                i += 1;
            }
            16 => {
                // Copy previous 3..6 times.
                if i == 0 {
                    return Err(ImageError::Corrupt("repeat before first length"));
                }
                let repeat = 3 + br.getbits(2)? as usize;
                if i + repeat > total_codes as usize {
                    return Err(ImageError::Corrupt("repeat overflow"));
                }
                let prev = lengths[i - 1];
                for _ in 0..repeat {
                    lengths[i] = prev;
                    i += 1;
                }
            }
            17 => {
                // 3..10 zero lengths.
                let repeat = 3 + br.getbits(3)? as usize;
                if i + repeat > total_codes as usize {
                    return Err(ImageError::Corrupt("zero repeat overflow"));
                }
                i += repeat;
            }
            18 => {
                // 11..138 zero lengths.
                let repeat = 11 + br.getbits(7)? as usize;
                if i + repeat > total_codes as usize {
                    return Err(ImageError::Corrupt("long zero repeat overflow"));
                }
                i += repeat;
            }
            _ => return Err(ImageError::Corrupt("invalid code length symbol")),
        }
    }

    // Split into litlen and dist.
    let litlen_lengths = &lengths[..hlit as usize];
    let dist_lengths = &lengths[hlit as usize..];

    let mut ll = HuffmanTable::new();
    ll.build_from_lengths(litlen_lengths)?;

    let mut d = HuffmanTable::new();
    d.build_from_lengths(dist_lengths)?;

    Ok((ll, d))
}

/// Adler-32 checksum (RFC 1950).
fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    // Process in chunks of 5552 to avoid overflow (NMAX).
    const NMAX: usize = 5552;
    for chunk in data.chunks(NMAX) {
        for &b in chunk {
            s1 = (s1 + u32::from(b)) % MOD;
            s2 = (s2 + s1) % MOD;
        }
    }
    (s2 << 16) | s1
}

/// Decompresses a zlib stream (2-byte header, DEFLATE data, Adler-32 trailer).
pub fn zlib_decompress(data: &[u8], size_hint: usize) -> Result<Vec<u8>, ImageError> {
    if data.len() < 2 {
        return Err(ImageError::Truncated);
    }
    let cmf = data[0];
    let flg = data[1];

    // Check compression method (must be 8 = DEFLATE).
    if cmf & 0x0F != 8 {
        return Err(ImageError::Corrupt("unsupported compression method"));
    }
    // Check header checksum.
    if ((u16::from(cmf) << 8) | u16::from(flg)) % 31 != 0 {
        return Err(ImageError::Corrupt("bad zlib header check"));
    }
    // FDICT not supported.
    if flg & 0x20 != 0 {
        return Err(ImageError::Unsupported("preset dictionary not supported"));
    }
    // CINFO (window size) must be <= 7.
    if cmf >> 4 > 7 {
        return Err(ImageError::Corrupt("invalid window size"));
    }

    // Decompress the DEFLATE data (everything between header and Adler-32 trailer).
    if data.len() < 6 {
        return Err(ImageError::Truncated);
    }
    let deflate_data = &data[2..data.len() - 4];
    let out = inflate(deflate_data, size_hint)?;

    // Verify Adler-32.
    let trailer = u32::from_be_bytes([
        data[data.len() - 4],
        data[data.len() - 3],
        data[data.len() - 2],
        data[data.len() - 1],
    ]);
    let computed = adler32(&out);
    if trailer != computed {
        return Err(ImageError::Corrupt("Adler-32 mismatch"));
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adler-32 (RFC 1950) of `data`.
    fn adler32(data: &[u8]) -> u32 {
        let mut s1: u32 = 1;
        let mut s2: u32 = 0;
        for &b in data {
            s1 = (s1 + u32::from(b)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        (s2 << 16) | s1
    }

    /// LSB-first bit writer used to hand-build DEFLATE streams.
    struct BitWriter {
        bytes: Vec<u8>,
        acc: u32,
        n: u32,
    }

    impl BitWriter {
        fn new() -> Self {
            Self {
                bytes: Vec::new(),
                acc: 0,
                n: 0,
            }
        }

        fn bits(&mut self, value: u32, count: u32) {
            for i in 0..count {
                self.acc |= ((value >> i) & 1) << self.n;
                self.n += 1;
                if self.n == 8 {
                    self.bytes.push(self.acc as u8);
                    self.acc = 0;
                    self.n = 0;
                }
            }
        }

        /// Writes a canonical Huffman code most-significant bit first, as DEFLATE requires.
        fn code(&mut self, code: u32, count: u32) {
            for i in 0..count {
                self.bits((code >> (count - 1 - i)) & 1, 1);
            }
        }

        /// Appends the raw bytes of a previously built (byte-aligned) sub-stream.
        fn extend_with(&mut self, bytes: &[u8]) {
            debug_assert_eq!(self.n, 0);
            self.bytes.extend_from_slice(bytes);
        }

        fn finish(mut self) -> Vec<u8> {
            if self.n > 0 {
                self.bytes.push(self.acc as u8);
                self.acc = 0;
                self.n = 0;
            }
            self.bytes
        }
    }

    /// RFC 1951 fixed literal/length code: (code, length).
    fn fixed_lit(sym: u16) -> (u32, u32) {
        match sym {
            0..=143 => (0x30 + u32::from(sym), 8),
            144..=255 => (0x190 + u32::from(sym - 144), 9),
            256..=279 => (u32::from(sym - 256), 7),
            _ => (0xC0 + u32::from(sym - 280), 8),
        }
    }

    /// Wraps `deflate` in a zlib frame carrying `payload`'s Adler-32.
    fn zlib_frame(deflate: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut v = vec![0x78, 0x01];
        v.extend_from_slice(deflate);
        v.extend_from_slice(&adler32(payload).to_be_bytes());
        v
    }

    /// One or more stored blocks holding `payload`; `final_block` sets BFINAL on the last.
    /// Always terminates: once the payload is exhausted (`n == 0`) the loop returns, so a
    /// non-final call never emits an endless stream of empty blocks.
    fn stored_block(payload: &[u8], final_block: bool) -> Vec<u8> {
        let mut v = Vec::new();
        let mut off = 0;
        loop {
            let remaining = payload.len().saturating_sub(off);
            let n = remaining.min(u16::MAX as usize);
            let last = final_block && off + n >= payload.len();
            v.push(u8::from(last));
            v.extend_from_slice(&(n as u16).to_le_bytes());
            v.extend_from_slice(&(!(n as u16)).to_le_bytes());
            v.extend_from_slice(&payload[off..off + n]);
            off += n;
            if last || n == 0 {
                return v;
            }
        }
    }

    #[test]
    fn decodes_stored_block() {
        let payload = b"LobsterOS stored block payload \x00\x01\xfe\xff";
        let stream = zlib_frame(&stored_block(payload, true), payload);
        assert_eq!(
            zlib_decompress(&stream, payload.len()).as_deref(),
            Ok(&payload[..])
        );
    }

    #[test]
    fn decodes_fixed_huffman_block() {
        // "abc" as fixed-Huffman literals, then a length-3 match at distance 3, then end-of-block.
        let mut w = BitWriter::new();
        w.bits(1, 1); // BFINAL
        w.bits(1, 2); // BTYPE = 01 fixed
        for &b in b"abc" {
            let (c, l) = fixed_lit(u16::from(b));
            w.code(c, l);
        }
        let (c, l) = fixed_lit(257); // length 3, no extra bits
        w.code(c, l);
        w.code(2, 5); // distance symbol 2 -> distance 3
        let (c, l) = fixed_lit(256); // end of block
        w.code(c, l);
        let expect = b"abcabc";
        let stream = zlib_frame(&w.finish(), expect);
        assert_eq!(zlib_decompress(&stream, 0).as_deref(), Ok(&expect[..]));
    }

    #[test]
    fn decodes_dynamic_huffman_block() {
        // Raw DEFLATE stream produced by zlib (level 9): a dynamic-Huffman block.
        // Verified byte-exact against zlib.
        // Generated with: zlib.compress(payload, level=9, wbits=-zlib.MAX_WBITS)
        let stream: &[u8] = &[
            0x1d, 0xca, 0xc1, 0x11, 0xc0, 0x40, 0x08, 0x02, 0xc0, 0x5a, 0x51, 0x3c, 0x81, 0xfe,
            0x0b, 0x88, 0x93, 0x1f, 0xb0, 0xc8, 0x92, 0xc3, 0xb6, 0xd2, 0xa5, 0xe9, 0x32, 0xb2,
            0x97, 0x03, 0x17, 0x40, 0x06, 0x7a, 0x0a, 0xcd, 0x11, 0xce, 0xd7, 0x35, 0x8f, 0x1e,
            0x54, 0x6a, 0x6b, 0x6f, 0xf6, 0xff, 0x40, 0xbb, 0x5b, 0xe1, 0xbc, 0x43, 0x6c, 0x6c,
            0x35, 0x6f, 0x96, 0xda, 0x94, 0xd9, 0x47, 0xbb, 0xc4, 0x64, 0x70, 0x02, 0x52, 0x93,
            0x43, 0x51, 0x1f,
        ];
        let payload = b"hihhijdcihjcbhecbiajghjcjaibaaddjahfhjdidehabhegibefdieabjbgbgideijahfhacicchjdefdieagjiihcdfhahhcidhidcjdeggdaejeahcdaddhejhhchdh";
        assert_eq!(inflate(stream, payload.len()).as_deref(), Ok(&payload[..]));
    }

    #[test]
    fn decodes_back_reference_at_max_distance() {
        // First block stores 32 768 bytes, the next references distance 32 768 (dist symbol 29,
        // 13 extra bits of zero) with length 258 (symbol 285).
        let pattern: Vec<u8> = (0..32768u32)
            .map(|i| (i.wrapping_mul(31) ^ (i >> 8)) as u8)
            .collect();
        let mut w = BitWriter::new();
        // A complete non-final stored block (3 header bits, then byte-aligned LEN/NLEN/data).
        w.extend_with(&stored_block(&pattern, false));
        w.bits(1, 1); // BFINAL = 1
        w.bits(1, 2); // BTYPE = 01 fixed
        let (c, l) = fixed_lit(285); // length 258, no extra bits
        w.code(c, l);
        w.code(29, 5); // distance symbol 29: base 24577, 13 extra bits
        w.bits(8191, 13); // 24577 + 8191 = 32768, the maximum distance
        let (c, l) = fixed_lit(256);
        w.code(c, l);
        let mut expect = pattern.clone();
        expect.extend_from_slice(&pattern[..258]);
        let stream = zlib_frame(&w.finish(), &expect);
        assert_eq!(
            zlib_decompress(&stream, expect.len()).as_deref(),
            Ok(&expect[..])
        );
    }

    #[test]
    fn zlib_rejects_bad_adler_checksum() {
        let payload = b"checksum me";
        let mut stream = zlib_frame(&stored_block(payload, true), payload);
        let last = stream.len() - 1;
        stream[last] ^= 0xFF;
        assert!(matches!(
            zlib_decompress(&stream, 0),
            Err(ImageError::Corrupt(_))
        ));
    }

    #[test]
    fn zlib_rejects_bad_header() {
        // CMF says method 8 but FLG breaks the 31-multiple check.
        assert!(matches!(
            zlib_decompress(&[0x78, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xFF], 0),
            Err(ImageError::Corrupt(_))
        ));
        // Compression method 9 is not deflate.
        assert!(matches!(
            zlib_decompress(&[0x79, 0x93], 0),
            Err(ImageError::Corrupt(_))
        ));
    }

    #[test]
    fn rejects_unknown_block_type() {
        let mut w = BitWriter::new();
        w.bits(1, 1); // BFINAL
        w.bits(3, 2); // BTYPE = 11 reserved
        let stream = zlib_frame(&w.finish(), b"");
        assert!(matches!(
            zlib_decompress(&stream, 0),
            Err(ImageError::Corrupt(_))
        ));
    }

    #[test]
    fn rejects_distance_before_output_start() {
        let mut w = BitWriter::new();
        w.bits(1, 1);
        w.bits(1, 2);
        let (c, l) = fixed_lit(257);
        w.code(c, l);
        w.code(0, 5); // distance 1, but nothing has been emitted yet
        let stream = zlib_frame(&w.finish(), b"");
        assert!(matches!(
            zlib_decompress(&stream, 0),
            Err(ImageError::Corrupt(_))
        ));
    }

    #[test]
    fn rejects_stored_length_complement_mismatch() {
        let v: &[u8] = &[0x01, 0x04, 0x00, 0x00, 0x00, b'a', b'b', b'c', b'd'];
        let stream = zlib_frame(&v, b"x");
        assert!(matches!(
            zlib_decompress(&stream, 0),
            Err(ImageError::Corrupt(_))
        ));
    }

    #[test]
    fn rejects_truncated_streams() {
        assert!(matches!(
            zlib_decompress(&[], 0),
            Err(ImageError::Truncated)
        ));
        assert!(matches!(
            zlib_decompress(&[0x78], 0),
            Err(ImageError::Truncated)
        ));
        let payload = b"truncated before the end of the stream";
        let mut stream = zlib_frame(&stored_block(payload, true), payload);
        stream.truncate(stream.len() - 4); // drop the Adler-32 trailer
        assert!(matches!(
            zlib_decompress(&stream, 0),
            Err(ImageError::Truncated)
        ));
        stream.truncate(3); // a deflate header that promises a final block never delivered
        assert!(matches!(
            zlib_decompress(&stream, 0),
            Err(ImageError::Truncated)
        ));
    }

    /// A raw-DEFLATE stream (Python zlib, wbits=-15, Z_HUFFMAN_ONLY, memLevel=1) over English
    /// text that zlib emits as several dynamic blocks followed by a final fixed block. Regression
    /// test for BUG 1: a fixed block after a dynamic block must not reuse the stale dynamic tables.
    #[test]
    fn fixed_block_after_dynamic_block() {
        let data = include_bytes!("../../../tests/fixtures/png/huff_then_fixed.df");
        let text = b"The quick brown fox jumps over the lazy dog. ".repeat(12);
        assert_eq!(inflate(data, 0).as_deref(), Ok(&text[..]));
    }

    /// A non-final fixed block (literals + EOB, ending mid-byte) followed by a final stored block.
    /// Regression test for BUG 2: a stored block after a Huffman block must read LEN/NLEN from the
    /// true byte boundary, not from mid-buffered-bits.
    #[test]
    fn stored_block_after_fixed_block() {
        let literals = b"hello";
        let payload = b"stored tail";

        let mut w = BitWriter::new();
        // Non-final fixed block: BFINAL=0, BTYPE=01 fixed, literals + EOB.
        // Total bits = 3 (header) + 8*5 (literals) + 7 (EOB) = 50 bits -> ends mid-byte.
        w.bits(0, 1); // BFINAL = 0
        w.bits(1, 2); // BTYPE = 01 fixed
        for &b in literals {
            let (c, l) = fixed_lit(u16::from(b));
            w.code(c, l);
        }
        let (c, l) = fixed_lit(256); // end of block
        w.code(c, l);

        // Final stored block starts immediately at the fixed block's last bit (bit 50):
        // BFINAL=1, BTYPE=00 stored (3 bits), then pad to the byte boundary.
        w.bits(1, 1); // BFINAL = 1
        w.bits(0, 2); // BTYPE = 00 stored
                      // 5 bits buffered after the header; 3 pad bits reach the byte boundary.
        w.bits(0, 3);

        let n = payload.len() as u16;
        w.extend_with(&n.to_le_bytes());
        w.extend_with(&(!n).to_le_bytes());
        w.extend_with(payload);

        let deflate = w.finish();
        let expect: Vec<u8> = literals.iter().chain(payload.iter()).copied().collect();
        let stream = zlib_frame(&deflate, &expect);
        assert_eq!(zlib_decompress(&stream, 0).as_deref(), Ok(&expect[..]));
    }
}
