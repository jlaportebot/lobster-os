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
    /// Boxed: several tables live at once, too many for a thread's stack.
    fast: alloc::boxed::Box<[u32; 1 << FAST_BITS]>,
    /// Canonical decode arrays for slow path.
    counts: [u16; 16],
    symbols: [u16; 288], // max 288 for lit/len
    max_sym: usize,
}

impl HuffmanTable {
    fn new() -> Self {
        Self {
            fast: alloc::boxed::Box::new([FAST_INVALID; 1 << FAST_BITS]),
            counts: [0; 16],
            symbols: [0; 288],
            max_sym: 0,
        }
    }

    /// Builds the table from an array of code lengths (one per symbol).
    /// `lengths[i]` = code length for symbol i (0 = unused).
    fn build_from_lengths(&mut self, lengths: &[u8]) -> Result<(), ImageError> {
        let (counts, max_sym) = Self::count_lengths(lengths)?;
        self.counts = counts;
        self.max_sym = max_sym;
        Self::assign_symbols(lengths, &counts, &mut self.symbols)?;
        Self::fill_fast_table(&counts, &self.symbols, &mut self.fast)?;
        Ok(())
    }

    /// Counts codes per length (1..=15); rejects lengths > 15.
    fn count_lengths(lengths: &[u8]) -> Result<([u16; 16], usize), ImageError> {
        let mut counts = [0u16; 16];
        let mut max_sym = 0;
        for &l in lengths {
            if l > 15 {
                return Err(ImageError::Corrupt("code length > 15"));
            }
            if l > 0 {
                counts[l as usize] += 1;
                max_sym = max_sym.max(lengths.len());
            }
        }
        Ok((counts, max_sym))
    }

    /// Collects symbols grouped by code length into `symbols`, in canonical order.
    fn assign_symbols(
        lengths: &[u8],
        counts: &[u16; 16],
        symbols: &mut [u16; 288],
    ) -> Result<(), ImageError> {
        let mut written = 0usize;
        for len in 1..=15usize {
            let count = counts[len] as usize;
            if count > 0 {
                let mut found = 0;
                for (sym, &l) in lengths.iter().enumerate() {
                    if usize::from(l) == len {
                        symbols[written] = sym as u16;
                        written += 1;
                        found += 1;
                        if found == count {
                            break;
                        }
                    }
                }
                if found != count {
                    return Err(ImageError::Corrupt("symbol count mismatch"));
                }
            }
        }
        Ok(())
    }

    /// Fills the fast/slow lookup table from canonical codes.
    fn fill_fast_table(
        counts: &[u16; 16],
        symbols: &[u16; 288],
        fast: &mut [u32; 1 << FAST_BITS],
    ) -> Result<(), ImageError> {
        *fast = [FAST_INVALID; 1 << FAST_BITS];
        let mut code = 0u16;
        let mut written = 0usize;
        for len in 1..=15usize {
            let count = counts[len] as usize;
            for _ in 0..count {
                let sym = symbols[written];
                written += 1;
                let rev = bit_reverse(u32::from(code), len as u32);
                if len <= FAST_BITS {
                    let step = 1u32 << (FAST_BITS - len);
                    for suffix in 0..step {
                        let idx = (rev | (suffix << len)) as usize;
                        fast[idx] = ((len as u32) << 16) | u32::from(sym);
                    }
                } else {
                    let idx = (rev & ((1u32 << FAST_BITS) - 1)) as usize;
                    fast[idx] = FAST_SLOW | ((len as u32) << 16) | u32::from(sym);
                }
                code += 1;
            }
            code <<= 1;
        }
        Ok(())
    }

    /// Builds the fixed literal/length table (RFC 1951 section 3.2.6): code lengths
    /// 8 for symbols 0..=143, 9 for 144..=255, 7 for 256..=279, 8 for 280..=287.
    fn fixed_litlen() -> Result<Self, ImageError> {
        let mut lengths = [0u8; 288];
        Self::fixed_lengths(&mut lengths);
        let mut t = Self::new();
        t.build_from_lengths(&lengths)?;
        Ok(t)
    }

    /// Fills `lengths` with the fixed litlen code lengths (RFC 1951 section 3.2.6).
    fn fixed_lengths(lengths: &mut [u8; 288]) {
        for l in &mut lengths[0..=143] {
            *l = 8;
        }
        for l in &mut lengths[144..=255] {
            *l = 9;
        }
        for l in &mut lengths[256..=279] {
            *l = 7;
        }
        for l in &mut lengths[280..=287] {
            *l = 8;
        }
    }

    /// Builds the fixed distance table (all 5-bit codes for symbols 0..=29).
    fn fixed_dist() -> Result<Self, ImageError> {
        let lengths = [5u8; 30];
        let mut t = Self::new();
        t.build_from_lengths(&lengths)?;
        Ok(t)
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

/// Decodes a stored (uncompressed) DEFLATE block starting at a byte boundary.
fn decode_stored_block(
    br: &mut BitReader,
    data: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), ImageError> {
    br.byte_align();
    let len = br.getbits(16)? as usize;
    let nlen = br.getbits(16)? as usize;
    if len != (!nlen & 0xFFFF) {
        return Err(ImageError::Corrupt("LEN/NLEN mismatch"));
    }
    // Give back whole buffered bytes so `pos` is the true next unread input byte.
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
    Ok(())
}

/// Copies `length` bytes from `distance` back into `out`.
fn copy_match(out: &mut Vec<u8>, length: usize, distance: usize) -> Result<(), ImageError> {
    if distance > MAX_DISTANCE || distance > out.len() {
        return Err(ImageError::Corrupt(
            "distance beyond output start or window",
        ));
    }
    if out.len() + length > MAX_INFLATE_BYTES {
        return Err(ImageError::TooLarge);
    }
    let src = out.len() - distance;
    for i in 0..length {
        out.push(out[src + i]);
    }
    Ok(())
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

    let litlen = HuffmanTable::fixed_litlen()?;
    let dist = HuffmanTable::fixed_dist()?;

    loop {
        let bfinal = br.getbits(1)?;
        let btype = br.getbits(2)?;

        match btype {
            0 => decode_stored_block(&mut br, data, &mut out)?,
            1 => {
                // Fixed Huffman.
                decode_huffman_block(&mut br, &mut out, &litlen, &dist)?;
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
            push_literal(out, sym)?;
        } else if sym == 256 {
            // End of block.
            return Ok(());
        } else {
            let (length, distance) = read_match(br, dist, out, sym - 257)?;
            if out.len() + length > MAX_INFLATE_BYTES {
                return Err(ImageError::TooLarge);
            }
            copy_match(out, length, distance)?;
        }
    }
}

/// Reads a length/distance pair after a length symbol, returning `(length, distance)`.
fn read_match(
    br: &mut BitReader,
    dist: &HuffmanTable,
    out: &[u8],
    len_sym: u16,
) -> Result<(usize, usize), ImageError> {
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
    let distance = distance as usize;
    if distance > MAX_DISTANCE || distance > out.len() {
        return Err(ImageError::Corrupt(
            "distance beyond output start or window",
        ));
    }
    Ok((length as usize, distance))
}

/// Appends a literal byte, enforcing the output size cap.
fn push_literal(out: &mut Vec<u8>, sym: u16) -> Result<(), ImageError> {
    if out.len() >= MAX_INFLATE_BYTES {
        return Err(ImageError::TooLarge);
    }
    out.push(sym as u8);
    Ok(())
}

/// Builds dynamic Huffman tables from the bit stream.
fn build_dynamic_tables(br: &mut BitReader) -> Result<(HuffmanTable, HuffmanTable), ImageError> {
    let (hlit, hdist, hclen) = read_dynamic_header(br)?;
    let cl_table = read_code_length_table(br, hclen)?;
    let total_codes = hlit + hdist;
    let lengths = read_litlen_dist_lengths(br, &cl_table, total_codes)?;

    let litlen_lengths = &lengths[..hlit as usize];
    let dist_lengths = &lengths[hlit as usize..];

    let mut ll = HuffmanTable::new();
    ll.build_from_lengths(litlen_lengths)?;

    let mut d = HuffmanTable::new();
    d.build_from_lengths(dist_lengths)?;

    Ok((ll, d))
}

/// Code length order (RFC 1951).
const CL_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// Reads HLIT/HDIST/HCLEN from the stream.
fn read_dynamic_header(br: &mut BitReader) -> Result<(u32, u32, u32), ImageError> {
    let hlit = br.getbits(5)? + 257;
    let hdist = br.getbits(5)? + 1;
    let hclen = br.getbits(4)? + 4;
    Ok((hlit, hdist, hclen))
}

/// Builds the code-length Huffman table from HCLEN code lengths.
fn read_code_length_table(br: &mut BitReader, hclen: u32) -> Result<HuffmanTable, ImageError> {
    let mut cl_lengths = [0u8; 19];
    for i in 0..hclen {
        let len = br.getbits(3)? as u8;
        cl_lengths[CL_ORDER[i as usize]] = len;
    }
    let mut cl_table = HuffmanTable::new();
    cl_table.max_sym = 19;
    cl_table.build_from_lengths(&cl_lengths)?;
    Ok(cl_table)
}

/// Decodes the litlen/dist code-length sequences, handling the 16/17/18 run codes.
fn read_litlen_dist_lengths(
    br: &mut BitReader,
    cl_table: &HuffmanTable,
    total_codes: u32,
) -> Result<Vec<u8>, ImageError> {
    let mut lengths = core::iter::repeat_n(0u8, total_codes as usize).collect::<Vec<u8>>();
    let mut i: usize = 0;
    while i < total_codes as usize {
        let sym = cl_table.decode(br)? as usize;
        match sym {
            0..=15 => {
                lengths[i] = sym as u8;
                i += 1;
            }
            16..=18 => {
                i = read_repeat(sym, br, &mut lengths, i, total_codes as usize)?;
            }
            _ => return Err(ImageError::Corrupt("invalid code length symbol")),
        }
    }
    Ok(lengths)
}

/// Decodes a run-length code (16/17/18), repeating into `lengths` from index `i`.
/// Returns the index just past the repeated lengths.
fn read_repeat(
    sym: usize,
    br: &mut BitReader,
    lengths: &mut [u8],
    mut i: usize,
    total: usize,
) -> Result<usize, ImageError> {
    let repeat = match sym {
        16 => {
            // Copy previous 3..6 times.
            if i == 0 {
                return Err(ImageError::Corrupt("repeat before first length"));
            }
            3 + br.getbits(2)? as usize
        }
        17 => {
            // 3..10 zero lengths.
            3 + br.getbits(3)? as usize
        }
        18 => {
            // 11..138 zero lengths.
            11 + br.getbits(7)? as usize
        }
        _ => return Err(ImageError::Corrupt("invalid code length symbol")),
    };
    if i + repeat > total {
        return Err(ImageError::Corrupt(match sym {
            16 => "repeat overflow",
            17 => "zero repeat overflow",
            _ => "long zero repeat overflow",
        }));
    }
    if sym == 16 {
        i = fill_repeat(lengths, i, lengths[i - 1], repeat);
    } else {
        i += repeat;
    }
    Ok(i)
}

/// Copies `prev` into `lengths` starting at `i`, `repeat` times, returning the new index.
fn fill_repeat(lengths: &mut [u8], mut i: usize, prev: u8, repeat: usize) -> usize {
    for _ in 0..repeat {
        lengths[i] = prev;
        i += 1;
    }
    i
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
    let trailer = adler_trailer(data);
    let computed = adler32(&out);
    if trailer != computed {
        return Err(ImageError::Corrupt("Adler-32 mismatch"));
    }

    Ok(out)
}

/// Reads the big-endian Adler-32 trailer from the last four bytes of `data`.
fn adler_trailer(data: &[u8]) -> u32 {
    let n = data.len();
    u32::from_be_bytes([data[n - 4], data[n - 3], data[n - 2], data[n - 1]])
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
        let stream = zlib_frame(v, b"x");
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

    /// Dynamic Huffman block(s) followed by a fixed Huffman block. The fixed block must decode
    /// with the fixed tables, not the dynamic tables left by the preceding block (regression for
    /// fixed-block-after-dynamic-block).
    #[test]
    fn fixed_block_after_dynamic_block() {
        // `huff_then_fixed.df` is zlib Z_HUFFMAN_ONLY output: dynamic block(s) then a final
        // fixed block, decoding to the text below.
        let stream = include_bytes!("../../../tests/fixtures/png/huff_then_fixed.df");
        let want: Vec<u8> = b"The quick brown fox jumps over the lazy dog. ".repeat(12);
        assert_eq!(inflate(stream, want.len()).as_deref(), Ok(&want[..]));
    }

    /// A non-final fixed Huffman block followed by a final stored block that starts mid-byte.
    /// The stored block's LEN/NLEN must be read from the true byte boundary (regression for
    /// stored-block-after-Huffman-block).
    #[test]
    fn stored_block_after_fixed_block() {
        let mut w = BitWriter::new();
        // Non-final fixed block: literals 'A','B' then EOB.
        w.bits(0, 1); // BFINAL = 0
        w.bits(1, 2); // BTYPE = fixed
        for &b in b"AB" {
            let (c, l) = fixed_lit(u16::from(b));
            w.code(c, l);
        }
        let (c, l) = fixed_lit(256); // EOB
        w.code(c, l);
        // Stored block header starts immediately at the current bit position (no inter-block
        // padding): BFINAL=1, BTYPE=stored.
        w.bits(1, 1); // BFINAL
        w.bits(0, 2); // BTYPE = stored
                      // Pad to the byte boundary before LEN/NLEN.
        while w.n > 0 {
            w.bits(0, 1);
        }
        let payload = b"stored payload";
        w.bits(payload.len() as u32, 16); // LEN
        w.bits((!payload.len() as u32) & 0xFFFF, 16); // NLEN
        w.extend_with(payload);
        let stream = w.finish();

        let mut want = b"AB".to_vec();
        want.extend_from_slice(payload);
        assert_eq!(inflate(&stream, want.len()).as_deref(), Ok(&want[..]));
    }
}
