//! Path-component name rules for the FAT32 volume: validation, short-name
//! generation and packing.
//!
//! A *long* name is the UTF-8 string the caller sees. A *short* name is the
//! 11-byte 8.3 name stored in the directory entry; a new entry gets a short
//! name either verbatim (when the long name already is an upper-case 8.3 name)
//! or generated from the long name (`BASIS~N.EXT`).

use super::FatError;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

/// Longest long name, counted in UTF-16 code units (FAT32 LFN limit).
const MAX_NAME_UTF16: usize = 255;

/// Longest basis kept before the `~N` tail when generating a short name.
const SHORT_BASIS_LEN: usize = 6;

/// Longest extension kept when generating a short name.
const SHORT_EXT_LEN: usize = 3;

/// Longest 8.3 basis including the `~N` tail.
const SHORT_NAME_LEN: usize = 8;

/// Characters a kept short-name character may come from (upper-case only).
const SHORT_SAFE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_$%'-@^`{}~!#&()";

/// Characters that may never appear in a path component.
const FORBIDDEN: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// Longest short-name serial number probed before giving up.
const SHORT_TAIL_LIMIT: u32 = 99999;

/// Reject names FAT32 cannot store.
pub(super) fn validate(name: &str) -> Result<(), FatError> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(FatError::InvalidName);
    }
    let mut units = 0usize;
    for ch in name.chars() {
        if FORBIDDEN.contains(&ch) || (ch as u32) < 0x20 || (ch as u32) == 0x7F {
            return Err(FatError::InvalidName);
        }
        units += ch.len_utf16();
    }
    if units > MAX_NAME_UTF16 {
        return Err(FatError::InvalidName);
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(FatError::InvalidName);
    }
    Ok(())
}

/// Split a long name at its last extension dot, ignoring a leading dot.
pub(super) fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(pos) if pos > 0 => (&name[..pos], &name[pos + 1..]),
        _ => (name, ""),
    }
}

/// True when `name` already is an upper-case 8.3 name and needs no LFN entry.
pub(super) fn is_short_name(name: &str) -> bool {
    let (basis, ext) = split_ext(name);
    if basis.is_empty() || basis.len() > SHORT_NAME_LEN || ext.len() > SHORT_EXT_LEN {
        return false;
    }
    basis.bytes().all(safe) && ext.bytes().all(safe)
}

/// True when `name` fits 8.3 after uppercasing and its base and extension
/// each use one case, so it can be stored as a short entry with NT case bits
/// instead of long-name entries. Names with spaces never qualify.
pub(super) fn is_case_short_name(name: &str) -> bool {
    let (basis, ext) = split_ext(name);
    if basis.is_empty() || basis.len() > SHORT_NAME_LEN || ext.len() > SHORT_EXT_LEN {
        return false;
    }
    [basis, ext].into_iter().all(|part| {
        let mixed = part.bytes().any(|b| b.is_ascii_lowercase())
            && part.bytes().any(|b| b.is_ascii_uppercase());
        !mixed && part.bytes().all(|b| safe(b.to_ascii_uppercase()))
    })
}

/// NT case bits (DIR_NTRes, byte 12) for an all-lowercase base/extension.
pub(super) fn short_case_bits(name: &str) -> u8 {
    let (basis, ext) = split_ext(name);
    let mut bits: u8 = 0;
    let basis_letters: Vec<u8> = basis.bytes().filter(|b| *b != b' ').collect();
    if !basis_letters.is_empty() && basis_letters.iter().all(|b| b.is_ascii_lowercase()) {
        bits |= 0x08;
    }
    if !ext.is_empty() {
        let ext_letters: Vec<u8> = ext.bytes().filter(|b| *b != b' ').collect();
        if !ext_letters.is_empty() && ext_letters.iter().all(|b| b.is_ascii_lowercase()) {
            bits |= 0x10;
        }
    }
    bits
}

/// True when a byte may appear verbatim in a short name.
fn safe(byte: u8) -> bool {
    SHORT_SAFE.contains(&byte)
}

/// Upper-case, strip spaces and dots, replace the rest with `_`.
fn clean_basis(basis: &str) -> String {
    let mut out = String::new();
    for ch in basis.chars() {
        if ch == ' ' || ch == '.' {
            continue;
        }
        let byte = if ch.is_ascii() {
            ch.to_ascii_uppercase() as u8
        } else {
            b'_'
        };
        out.push(if safe(byte) { byte as char } else { '_' });
    }
    out
}

/// Upper-case extension, same cleaning rules.
fn clean_ext(ext: &str) -> String {
    let mut out = String::new();
    for ch in ext.chars() {
        if ch == ' ' || ch == '.' {
            continue;
        }
        let byte = if ch.is_ascii() {
            ch.to_ascii_uppercase() as u8
        } else {
            b'_'
        };
        out.push(if safe(byte) { byte as char } else { '_' });
    }
    out.truncate(SHORT_EXT_LEN);
    out
}

/// Generate the smallest unused `BASIS~N.EXT` display name for `long`.
///
/// `taken` answers whether a candidate short name is already used in the
/// directory that will hold the new entry.
pub(super) fn generate_short(long: &str, taken: &dyn Fn(&str) -> bool) -> String {
    let (basis_raw, ext_raw) = split_ext(long);
    let mut basis = clean_basis(basis_raw);
    if basis.len() > SHORT_BASIS_LEN {
        basis.truncate(SHORT_BASIS_LEN);
    }
    if basis.is_empty() {
        basis.push('_');
    }
    let ext = clean_ext(ext_raw);
    for serial in 1..=SHORT_TAIL_LIMIT {
        let digits = serial_digits(serial);
        let keep = SHORT_NAME_LEN - digits - 1;
        let mut candidate = String::with_capacity(keep + digits + 4);
        basis
            .as_str()
            .chars()
            .take(keep)
            .for_each(|c| candidate.push(c));
        candidate.push('~');
        let _ = core::fmt::Write::write_fmt(&mut candidate, format_args!("{serial}"));
        if !ext.is_empty() {
            candidate.push('.');
            candidate.push_str(&ext);
        }
        if !taken(&candidate) {
            return candidate;
        }
    }
    String::from("_")
}

/// Number of decimal digits in a serial number.
fn serial_digits(serial: u32) -> usize {
    let mut digits = 1;
    let mut value = serial / 10;
    while value > 0 {
        digits += 1;
        value /= 10;
    }
    digits
}

/// Pack a display short name (`NAME.EXT`, upper-case, unpadded) into 11 bytes.
pub(super) fn pack_short(display: &str) -> Option<[u8; 11]> {
    let (basis, ext) = split_ext(display);
    if basis.is_empty() || basis.len() > SHORT_NAME_LEN || ext.len() > SHORT_EXT_LEN {
        return None;
    }
    if !basis.bytes().all(|b| safe(b) || b == b' ') || !ext.bytes().all(|b| safe(b) || b == b' ') {
        return None;
    }
    let mut packed = [b' '; 11];
    for (i, b) in basis.bytes().take(8).enumerate() {
        packed[i] = b;
    }
    for (i, b) in ext.bytes().take(3).enumerate() {
        packed[8 + i] = b;
    }
    Some(packed)
}

/// Display form of a packed 11-byte short name: `NAME.EXT` without padding.
#[cfg(test)]
pub(super) fn short_display(name: &[u8; 11]) -> String {
    short_display_case(name, 0)
}

/// Display form of a packed 11-byte short name honoring the NT case bits
/// (DIR_NTRes): bit 0x08 lowercases the 8-char base, bit 0x10 lowercases the
/// 3-char extension.
pub(super) fn short_display_case(name: &[u8; 11], nt_reserved: u8) -> String {
    let mut out = String::with_capacity(12);
    let basis_last = name[..8]
        .iter()
        .rposition(|b| *b != b' ')
        .map_or(0, |p| p + 1);
    let base_lower = nt_reserved & 0x08 != 0;
    for byte in &name[..basis_last] {
        let c = byte_ascii(*byte);
        out.push(if base_lower {
            c.to_ascii_lowercase()
        } else {
            c
        });
    }
    let ext_last = name[8..]
        .iter()
        .rposition(|b| *b != b' ')
        .map_or(0, |p| p + 1);
    if ext_last > 0 {
        out.push('.');
        let ext_lower = nt_reserved & 0x10 != 0;
        for byte in &name[8..8 + ext_last] {
            let c = byte_ascii(*byte);
            out.push(if ext_lower { c.to_ascii_lowercase() } else { c });
        }
    }
    out
}

/// Map an OEM name byte to a displayable character (Latin-1 fallback).
fn byte_ascii(byte: u8) -> char {
    if byte.is_ascii() {
        byte as char
    } else {
        char::from_u32(byte as u32).unwrap_or('_')
    }
}

/// How a new name is stored in a directory.
pub(super) struct NamePlan {
    pub(super) short: [u8; 11],
    /// NT case bits of the short entry.
    pub(super) nt_reserved: u8,
    /// Whether long-name entries are needed.
    pub(super) needs_long: bool,
}

/// Choose a short name for `name` that no entry in `taken` uses.
pub(super) fn plan_name(name: &str, taken: &BTreeSet<[u8; 11]>) -> Result<NamePlan, FatError> {
    let exact = if is_short_name(name) {
        pack_short(name).map(|short| (short, 0))
    } else if is_case_short_name(name) {
        pack_short(&name.to_ascii_uppercase()).map(|short| (short, short_case_bits(name)))
    } else {
        None
    };
    if let Some((short, nt_reserved)) = exact.filter(|(short, _)| !taken.contains(short)) {
        return Ok(NamePlan {
            short,
            nt_reserved,
            needs_long: false,
        });
    }
    let used = |candidate: &str| pack_short(candidate).is_none_or(|p| taken.contains(&p));
    let short = pack_short(&generate_short(name, &used))
        .filter(|short| !taken.contains(short))
        .ok_or(FatError::NoSpace)?;
    Ok(NamePlan {
        short,
        nt_reserved: 0,
        needs_long: true,
    })
}

/// Case-fold a name for lookups (ASCII case-fold is enough).
pub(super) fn fold(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        out.extend(ch.to_lowercase());
    }
    out
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn rejects_bad_names() {
        assert!(validate("").is_err());
        assert!(validate("..").is_err());
        assert!(validate("a/b").is_err());
        assert!(validate("a:b").is_err());
        assert!(validate("a*b").is_err());
        assert!(validate("a?b").is_err());
        assert!(validate("a\"b").is_err());
        assert!(validate("a<b").is_err());
        assert!(validate("a>b").is_err());
        assert!(validate("a|b").is_err());
        assert!(validate("a\\b").is_err());
        assert!(validate("bad\tname").is_err());
        assert!(validate("trailing.").is_err());
        assert!(validate("trailing ").is_err());
        assert!(validate(&"x".repeat(256)).is_err());
        assert!(validate("ok name.txt").is_ok());
        assert!(validate("a".repeat(255).as_str()).is_ok());
    }

    #[test]
    fn short_name_detection() {
        assert!(is_short_name("README.TXT"));
        assert!(is_short_name("A"));
        assert!(is_short_name("README2.TXT"));
        assert!(!is_short_name("README.TXTX"));
        assert!(is_short_name("LONGNAME.TXT"));
        assert!(!is_short_name("tiny.bin"));
        assert!(!is_short_name("one-renamed.bin"));
        assert!(!is_short_name("hello world.txt"));
        assert!(!is_short_name("README.TAR.GZ"));
    }

    #[test]
    fn short_name_case_bits_read() {
        // NT case bits (DIR_NTRes byte 12) lower the base (0x08) and/or
        // extension (0x10) when there is no preceding LFN entry.
        assert_eq!(short_display_case(&*b"ONE     BIN", 0x08 | 0x10), "one.bin");
        assert_eq!(short_display_case(&*b"ONE     BIN", 0x08), "one.BIN");
        assert_eq!(short_display_case(&*b"ONE     BIN", 0x10), "ONE.bin");
        assert_eq!(short_display_case(&*b"ONE     BIN", 0), "ONE.BIN");
        assert_eq!(short_display_case(&*b"MANY       ", 0x08), "many");
        assert_eq!(short_display_case(&*b"README  TXT", 0), "README.TXT");
    }

    #[test]
    fn short_name_generation_matches_mtools() {
        let none = |_: &str| false;
        assert_eq!(
            generate_short(
                "A very long file name that needs several LFN entries.markdown",
                &none
            ),
            "AVERYL~1.MAR"
        );
        assert_eq!(
            generate_short("mixed.Case.Name.tar.gz", &none),
            "MIXEDC~1.GZ"
        );
        assert_eq!(generate_short("hello world.txt", &none), "HELLOW~1.TXT");
        assert_eq!(generate_short("empty2", &none), "EMPTY2~1");
        assert_eq!(generate_short("one-renamed.bin", &none), "ONE-RE~1.BIN");
        let one = |_: &str| false;
        assert_eq!(
            generate_short("g000 with a long name.bin", &one),
            "G000WI~1.BIN"
        );
    }

    #[test]
    fn short_name_serial_avoids_taken() {
        let taken = |c: &str| c == "G000WI~1.BIN";
        assert_eq!(
            generate_short("g000 with a long name.bin", &taken),
            "G000WI~2.BIN"
        );
        let taken = |c: &str| c == "EMPTY~1";
        assert_eq!(generate_short("empty", &taken), "EMPTY~2");
    }

    #[test]
    fn short_name_long_serial_keeps_eight_bytes() {
        let taken = |c: &str| c.ends_with(".TXT") && !c.contains("~12");
        let got = generate_short("abcdef-junk.txt", &taken);
        let (basis, ext) = split_ext(&got);
        assert!(basis.len() <= 8, "{got}");
        assert_eq!(ext, "TXT");
        assert!(basis.ends_with("~12"), "{got}");
    }

    #[test]
    fn packs_and_displays_short_names() {
        let packed = pack_short("README.TXT").expect("pack");
        assert_eq!(&packed, b"README  TXT");
        assert_eq!(short_display(&packed), "README.TXT");
        assert_eq!(short_display(b"ZERO    BIN"), "ZERO.BIN");
        assert_eq!(short_display(b"NEWDIR     "), "NEWDIR");
        assert!(pack_short("TOOLONGFILENAME.TXT").is_none());
    }

    #[test]
    fn folds_case() {
        assert_eq!(fold("README.TXT"), "readme.txt");
        assert_eq!(fold("MixedCaseDir"), "mixedcasedir");
    }
}
