//! FAT32 directory entry parsing, LFN decoding and entry construction.

use super::names::short_display_case;
use super::FatError;
use super::FatTimestamp;
use alloc::string::String;
use alloc::vec::Vec;

/// Offset of the creation-time tenths, valid from 0 to 199.
pub(super) const OFF_TENTHS: usize = 13;
/// Tenths value marking the source of a rename that is under way. The new
/// name never carries it.
pub(super) const MOVING: u8 = 0xFF;

/// Size of a single directory entry (always 32 bytes).
pub(super) const DIR_ENTRY_SIZE: usize = 32;

/// Entries that fit in one 512-byte sector.
pub(super) const ENTRIES_PER_SECTOR: usize = 512 / DIR_ENTRY_SIZE;

/// Attribute flags.
const ATTR_READ_ONLY: u8 = 0x01;
const ATTR_HIDDEN: u8 = 0x02;
const ATTR_SYSTEM: u8 = 0x04;
const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;
const ATTR_LFN: u8 = ATTR_READ_ONLY | ATTR_HIDDEN | ATTR_SYSTEM | ATTR_VOLUME_ID;

/// DIR_NTRes (byte 12) case bits.
const NT_RES_BASE_LOWER: u8 = 0x08; // 8-char base is lowercase
const NT_RES_EXT_LOWER: u8 = 0x10; // 3-char extension is lowercase

/// Cluster number zero in the entry means "no cluster allocated".
const CLUSTER_ZERO: u32 = 0;

/// A parsed view of one directory entry slot (32 bytes).
#[derive(Debug, Clone)]
pub(super) struct DirEntryView {
    pub raw: [u8; DIR_ENTRY_SIZE],
    pub name: [u8; 11],
    pub attr: u8,
    pub nt_reserved: u8,
    pub creation_time_tenth: u8,
    pub creation_time: u16,
    pub creation_date: u16,
    pub last_access_date: u16,
    pub first_cluster_high: u16,
    pub last_write_time: u16,
    pub last_write_date: u16,
    pub first_cluster_low: u16,
    pub file_size: u32,
}

impl DirEntryView {
    /// First data cluster (0 for empty files).
    pub(super) fn cluster(&self) -> u32 {
        ((self.first_cluster_high as u32) << 16) | (self.first_cluster_low as u32)
    }

    /// True when this slot is a long-name entry.
    pub(super) fn is_lfn(&self) -> bool {
        self.attr == ATTR_LFN
    }

    /// True when this slot is a volume label.
    pub(super) fn is_volume_label(&self) -> bool {
        self.attr == ATTR_VOLUME_ID && !self.is_lfn()
    }

    /// True when this slot is the "." or ".." entry.
    pub(super) fn is_dot(&self) -> bool {
        self.name[0] == b'.'
    }

    /// True when this slot is empty (end of directory).
    pub(super) fn is_empty(&self) -> bool {
        self.raw[0] == 0x00
    }

    /// True when this slot is deleted.
    pub(super) fn is_deleted(&self) -> bool {
        self.raw[0] == 0xE5
    }

    /// True when this slot is a regular file entry.
    pub(super) fn is_file(&self) -> bool {
        !self.is_lfn()
            && !self.is_volume_label()
            && !self.is_dot()
            && !self.is_empty()
            && !self.is_deleted()
    }

    /// True when this slot is a directory entry.
    pub(super) fn is_dir(&self) -> bool {
        self.is_file() && (self.attr & ATTR_DIRECTORY) != 0
    }

    /// Display name: LFN name if available, else the 8.3 short name honoring
    /// the NT case bits (DIR_NTRes).
    pub(super) fn display_name(&self, long: Option<&str>) -> String {
        long.map(String::from)
            .unwrap_or_else(|| short_display_case(&self.name, self.nt_reserved))
    }
}

/// Parse exactly 32 bytes into a `DirEntryView`.
pub(super) fn parse_entry(raw: &[u8]) -> Result<DirEntryView, FatError> {
    let slice = raw
        .get(..DIR_ENTRY_SIZE)
        .ok_or(FatError::Corrupt("short dir entry"))?;
    let mut entry = DirEntryView {
        raw: [0; DIR_ENTRY_SIZE],
        name: [0; 11],
        attr: 0,
        nt_reserved: 0,
        creation_time_tenth: 0,
        creation_time: 0,
        creation_date: 0,
        last_access_date: 0,
        first_cluster_high: 0,
        last_write_time: 0,
        last_write_date: 0,
        first_cluster_low: 0,
        file_size: 0,
    };
    entry.raw.copy_from_slice(slice);
    entry.name.copy_from_slice(&slice[0..11]);
    entry.attr = slice[11];
    entry.nt_reserved = slice[12];
    entry.creation_time_tenth = slice[13];
    entry.creation_time = u16::from_le_bytes([slice[14], slice[15]]);
    entry.creation_date = u16::from_le_bytes([slice[16], slice[17]]);
    entry.last_access_date = u16::from_le_bytes([slice[18], slice[19]]);
    entry.first_cluster_high = u16::from_le_bytes([slice[20], slice[21]]);
    entry.last_write_time = u16::from_le_bytes([slice[22], slice[23]]);
    entry.last_write_date = u16::from_le_bytes([slice[24], slice[25]]);
    entry.first_cluster_low = u16::from_le_bytes([slice[26], slice[27]]);
    entry.file_size = u32::from_le_bytes([slice[28], slice[29], slice[30], slice[31]]);
    Ok(entry)
}

/// A chunk of an LFN entry (13 UTF-16 code units spread across three fields).
#[derive(Debug, Clone, Copy)]
pub(super) struct LfnChunk {
    sequence: u8,
    checksum: u8,
    units: [u16; 13],
}

/// Parse a 32-byte slot as an LFN entry.
pub(super) fn parse_lfn(raw: &[u8]) -> Option<LfnChunk> {
    if raw[11] != ATTR_LFN {
        return None;
    }
    let sequence = raw[0];
    let checksum = raw[13];
    if raw[12] != 0 {
        return None;
    }
    if raw[26] != 0 || raw[27] != 0 {
        return None;
    }
    let mut units = [0u16; 13];
    // Part 1: offsets 1..10 (5 u16)
    for i in 0..5 {
        units[i] = u16::from_le_bytes([raw[1 + i * 2], raw[1 + i * 2 + 1]]);
    }
    // Part 2: offsets 14..25 (6 u16)
    for i in 0..6 {
        units[5 + i] = u16::from_le_bytes([raw[14 + i * 2], raw[14 + i * 2 + 1]]);
    }
    // Part 3: offsets 28..31 (2 u16)
    for i in 0..2 {
        units[11 + i] = u16::from_le_bytes([raw[28 + i * 2], raw[28 + i * 2 + 1]]);
    }
    Some(LfnChunk {
        sequence,
        checksum,
        units,
    })
}

/// Decode a sequence of LFN chunks (in disk order: highest sequence first)
/// into a UTF-8 string. Returns None on any checksum mismatch or invalid UTF-16.
pub(super) fn decode_lfn(chunks: &[LfnChunk], short_checksum: u8) -> Option<String> {
    if chunks.is_empty() {
        return None;
    }
    let total = chunks.len();
    if (chunks[0].sequence & 0x40) == 0 || (chunks[0].sequence & 0x1F) as usize != total {
        return None;
    }
    for (i, chunk) in chunks.iter().enumerate() {
        let expected = total - i;
        if (chunk.sequence & 0x1F) as usize != expected || chunk.checksum != short_checksum {
            return None;
        }
    }
    let mut utf16 = Vec::with_capacity(total * 13);
    for chunk in chunks.iter().rev() {
        for &unit in &chunk.units {
            if unit == 0 {
                break;
            }
            if unit == 0xFFFF {
                continue;
            }
            utf16.push(unit);
        }
    }
    String::from_utf16(&utf16).ok()
}

/// Compute the LFN checksum of a packed 11-byte short name.
pub(super) fn lfn_checksum(short: &[u8; 11]) -> u8 {
    let mut sum: u8 = 0;
    for &b in short {
        sum = sum.wrapping_shr(1) | sum.wrapping_shl(7);
        sum = sum.wrapping_add(b);
    }
    sum
}

/// Convert a DOS date (bits 9-15: year since 1980, 5-8: month, 0-4: day) to `FatTimestamp` parts.
fn decode_date(date: u16) -> (u16, u8, u8) {
    let year = (date >> 9) + 1980;
    let month = ((date >> 5) & 0xF) as u8;
    let day = (date & 0x1F) as u8;
    (year, month, day)
}

/// Convert a DOS time (bits 11-15: hour, 5-10: minute, 0-4: second/2) to `FatTimestamp` parts.
fn decode_time(time: u16) -> (u8, u8, u8) {
    let hour = (time >> 11) as u8;
    let minute = ((time >> 5) & 0x3F) as u8;
    let second = ((time & 0x1F) << 1) as u8;
    (hour, minute, second)
}

/// Extract the modification timestamp from a directory entry.
pub(super) fn entry_timestamp(entry: &DirEntryView) -> FatTimestamp {
    let (year, month, day) = decode_date(entry.last_write_date);
    let (hour, minute, second) = decode_time(entry.last_write_time);
    FatTimestamp {
        year,
        month,
        day,
        hour,
        minute,
        second,
    }
}

/// Encode a `FatTimestamp` into a DOS date field.
fn encode_date(ts: &FatTimestamp) -> u16 {
    let year = ts.year.saturating_sub(1980).min(127) as u16;
    let month = ts.month.clamp(1, 12) as u16;
    let day = ts.day.clamp(1, 31) as u16;
    (year << 9) | (month << 5) | day
}

/// Encode a `FatTimestamp` into a DOS time field.
fn encode_time(ts: &FatTimestamp) -> u16 {
    let hour = ts.hour.min(23) as u16;
    let minute = ts.minute.min(59) as u16;
    let second = (ts.second / 2).min(29) as u16;
    (hour << 11) | (minute << 5) | second
}

/// A prepared 32-byte directory entry ready to be written.
#[derive(Debug, Clone)]
pub(super) struct PreparedEntry {
    pub bytes: [u8; DIR_ENTRY_SIZE],
}

/// Build a short (8.3) directory entry.
pub(super) fn build_short_entry(
    short: &[u8; 11],
    attr: u8,
    nt_reserved: u8,
    cluster: u32,
    size: u32,
    ts: &FatTimestamp,
) -> PreparedEntry {
    let mut bytes = [0u8; DIR_ENTRY_SIZE];
    bytes[0..11].copy_from_slice(short);
    bytes[11] = attr;
    bytes[12] = nt_reserved; // NT reserved
    bytes[13] = 0; // creation time tenth
    let ct = encode_time(ts);
    let cd = encode_date(ts);
    bytes[14..16].copy_from_slice(&ct.to_le_bytes());
    bytes[16..18].copy_from_slice(&cd.to_le_bytes());
    bytes[18..20].copy_from_slice(&cd.to_le_bytes()); // last access date
    bytes[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    bytes[22..24].copy_from_slice(&ct.to_le_bytes());
    bytes[24..26].copy_from_slice(&cd.to_le_bytes());
    bytes[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
    bytes[28..32].copy_from_slice(&size.to_le_bytes());
    PreparedEntry { bytes }
}

/// Build an LFN entry from one 13-unit chunk.
fn build_lfn_entry(
    chunk: &[u16; 13],
    sequence: u8,
    last: bool,
    checksum: u8,
) -> [u8; DIR_ENTRY_SIZE] {
    let mut bytes = [0u8; DIR_ENTRY_SIZE];
    bytes[0] = sequence | if last { 0x40 } else { 0 };
    bytes[11] = ATTR_LFN;
    bytes[12] = 0;
    bytes[13] = checksum;
    bytes[26] = 0;
    bytes[27] = 0;
    for i in 0..5 {
        bytes[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&chunk[i].to_le_bytes());
    }
    for i in 0..6 {
        bytes[14 + i * 2..14 + i * 2 + 2].copy_from_slice(&chunk[5 + i].to_le_bytes());
    }
    for i in 0..2 {
        bytes[28 + i * 2..28 + i * 2 + 2].copy_from_slice(&chunk[11 + i].to_le_bytes());
    }
    bytes
}

/// Split a long name into 13-unit chunks (last chunk first in returned vec).
pub(super) fn lfn_chunks(name: &str) -> Vec<[u16; 13]> {
    let mut utf16 = Vec::new();
    for ch in name.chars() {
        let mut buf = [0u16; 2];
        utf16.extend_from_slice(ch.encode_utf16(&mut buf));
    }
    let mut chunks = Vec::new();
    for window in utf16.chunks(13) {
        let mut chunk = [0u16; 13];
        let end = window.len();
        chunk[..end].copy_from_slice(window);
        if end < 13 {
            chunk[end] = 0;
            for i in end + 1..13 {
                chunk[i] = 0xFFFF;
            }
        }
        chunks.push(chunk);
    }
    chunks
}

/// Build the full entry set (LFN entries + short entry) for a long name.
pub(super) fn build_entry_set(
    long: &str,
    short: &[u8; 11],
    attr: u8,
    nt_reserved: u8,
    cluster: u32,
    size: u32,
    ts: &FatTimestamp,
) -> Vec<PreparedEntry> {
    let checksum = lfn_checksum(short);
    let chunks = lfn_chunks(long);
    let mut set = Vec::with_capacity(chunks.len() + 1);
    for (i, chunk) in chunks.iter().enumerate().rev() {
        let sequence = (i + 1) as u8;
        let last = i + 1 == chunks.len();
        set.push(PreparedEntry {
            bytes: build_lfn_entry(chunk, sequence, last, checksum),
        });
    }
    set.push(build_short_entry(
        short,
        attr,
        nt_reserved,
        cluster,
        size,
        ts,
    ));
    set
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use alloc::string::String;

    #[test]
    fn parses_short_entry() {
        let mut raw = [0u8; DIR_ENTRY_SIZE];
        raw[0..11].copy_from_slice(b"TEST    TXT");
        raw[11] = ATTR_ARCHIVE;
        raw[20..22].copy_from_slice(&0u16.to_le_bytes());
        raw[26..28].copy_from_slice(&5u16.to_le_bytes());
        raw[28..32].copy_from_slice(&1234u32.to_le_bytes());
        raw[22..24].copy_from_slice(
            &encode_time(&FatTimestamp {
                year: 2026,
                month: 11,
                day: 25,
                hour: 12,
                minute: 34,
                second: 56,
            })
            .to_le_bytes(),
        );
        raw[24..26].copy_from_slice(
            &encode_date(&FatTimestamp {
                year: 2026,
                month: 11,
                day: 25,
                hour: 12,
                minute: 34,
                second: 56,
            })
            .to_le_bytes(),
        );
        let entry = parse_entry(&raw).expect("parse");
        assert_eq!(entry.cluster(), 5);
        assert_eq!(entry.file_size, 1234);
        assert!(!entry.is_lfn());
        assert!(!entry.is_volume_label());
        assert!(!entry.is_dot());
        assert!(!entry.is_empty());
        assert!(!entry.is_deleted());
        assert!(entry.is_file());
        assert!(!entry.is_dir());
        assert_eq!(entry_timestamp(&entry).year, 2026);
    }

    #[test]
    fn parses_volume_label() {
        let mut raw = [0u8; DIR_ENTRY_SIZE];
        raw[0..11].copy_from_slice(b"VOLUME     ");
        raw[11] = ATTR_VOLUME_ID;
        let entry = parse_entry(&raw).expect("parse");
        assert!(entry.is_volume_label());
        assert!(!entry.is_lfn());
        assert!(!entry.is_file());
    }

    #[test]
    fn parses_dot_entries() {
        let mut raw = [0u8; DIR_ENTRY_SIZE];
        raw[0] = b'.';
        raw[1..11].copy_from_slice(b"          ");
        raw[11] = ATTR_DIRECTORY;
        raw[20..22].copy_from_slice(&0u16.to_le_bytes());
        raw[26..28].copy_from_slice(&2u16.to_le_bytes());
        let entry = parse_entry(&raw).expect("parse");
        assert!(entry.is_dot());
        assert!(!entry.is_file());
        assert!(!entry.is_lfn());
    }

    #[test]
    fn rejects_short_raw() {
        assert!(parse_entry(&[0u8; 31]).is_err());
    }

    #[test]
    fn lfn_checksum_matches_mtools() {
        let short = *b"HELLOW~1TXT";
        assert_eq!(lfn_checksum(&short), 0x1B);
        let short = *b"AVERYL~1MAR";
        assert_eq!(lfn_checksum(&short), 0xF0);
        let short = *b"MIXEDC~1GZ ";
        assert_eq!(lfn_checksum(&short), 0xB1);
    }

    #[test]
    fn lfn_chunks_split_13_units() {
        let chunks = lfn_chunks("hello world.txt");
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0][0], 'h' as u16);
        assert_eq!(chunks[0][11], '.' as u16);
        let chunks = lfn_chunks("A very long file name that needs several LFN entries.markdown");
        assert_eq!(chunks.len(), 5);
    }

    #[test]
    fn decode_lfn_round_trip() {
        let long = "Mixed Case Dir";
        let short = *b"MIXEDC~1   ";
        let checksum = lfn_checksum(&short);
        let chunks = lfn_chunks(long);
        let mut lfn_chunks_vec = Vec::new();
        for (i, chunk) in chunks.iter().enumerate().rev() {
            let seq = (i + 1) as u8;
            let last = i + 1 == chunks.len();
            lfn_chunks_vec.push(LfnChunk {
                sequence: seq | if last { 0x40 } else { 0 },
                checksum,
                units: *chunk,
            });
        }
        let decoded = decode_lfn(&lfn_chunks_vec, checksum).expect("decode");
        assert_eq!(decoded, long);
    }

    #[test]
    fn decode_lfn_rejects_bad_checksum() {
        let long = "hello world.txt";
        let short = *b"HELLOW~1TXT";
        let checksum = lfn_checksum(&short);
        let chunks = lfn_chunks(long);
        let mut lfn_chunks_vec = Vec::new();
        for (i, chunk) in chunks.iter().enumerate().rev() {
            let seq = (i + 1) as u8;
            let last = i + 1 == chunks.len();
            lfn_chunks_vec.push(LfnChunk {
                sequence: seq | if last { 0x40 } else { 0 },
                checksum: checksum ^ 1, // wrong
                units: *chunk,
            });
        }
        assert!(decode_lfn(&lfn_chunks_vec, checksum).is_none());
    }

    #[test]
    fn build_entry_set_round_trip() {
        let long = "hello world.txt";
        let short = *b"HELLOW~1TXT";
        let set = build_entry_set(
            long,
            &short,
            ATTR_ARCHIVE,
            0,
            10,
            5000,
            &FatTimestamp {
                year: 2026,
                month: 11,
                day: 25,
                hour: 12,
                minute: 34,
                second: 56,
            },
        );
        assert_eq!(set.len(), 3);
        // First is LFN
        assert_eq!(set[0].bytes[11], ATTR_LFN);
        assert_eq!(set[1].bytes[11], ATTR_LFN);
        // Last is short
        assert_eq!(&set[2].bytes[0..11], &short);
    }

    #[test]
    fn build_short_entry_preserves_timestamp() {
        let short = *b"TEST    TXT";
        let ts = FatTimestamp {
            year: 2026,
            month: 11,
            day: 25,
            hour: 12,
            minute: 34,
            second: 56,
        };
        let entry = build_short_entry(&short, ATTR_ARCHIVE, 0, 5, 1000, &ts);
        let view = parse_entry(&entry.bytes).expect("parse");
        let rt = entry_timestamp(&view);
        assert_eq!(rt.year, 2026);
        assert_eq!(rt.month, 11);
        assert_eq!(rt.day, 25);
        assert_eq!(rt.hour, 12);
        assert_eq!(rt.minute, 34);
        // seconds are stored in 2-second units
        assert!((rt.second == 56 || rt.second == 55));
    }
}
