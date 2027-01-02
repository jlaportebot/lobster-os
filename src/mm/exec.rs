//! ELF64 loader helpers (`PT_LOAD`, `PT_INTERP`) and Linux initial user stack
//! construction with the full auxiliary vector.

use crate::mm::vma::PAGE_SIZE;
use alloc::vec::Vec;

/// ELF magic bytes.
pub const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
/// ELF class 64-bit.
pub const ELFCLASS64: u8 = 2;
/// Little-endian encoding.
pub const ELFDATA2LSB: u8 = 1;
/// AArch64 machine type.
pub const EM_AARCH64: u16 = 183;
/// Program header type: loadable segment.
pub const PT_LOAD: u32 = 1;
/// Program header type: dynamic interpreter path.
pub const PT_INTERP: u32 = 3;

/// Linux auxiliary vector keys.
pub const AT_NULL: u64 = 0;
pub const AT_PHDR: u64 = 3;
pub const AT_PHENT: u64 = 4;
pub const AT_PHNUM: u64 = 5;
pub const AT_PAGESZ: u64 = 6;
pub const AT_BASE: u64 = 7;
pub const AT_FLAGS: u64 = 8;
pub const AT_ENTRY: u64 = 9;
pub const AT_UID: u64 = 11;
pub const AT_EUID: u64 = 12;
pub const AT_GID: u64 = 13;
pub const AT_EGID: u64 = 14;
pub const AT_SECURE: u64 = 23;
pub const AT_RANDOM: u64 = 25;
pub const AT_EXECFN: u64 = 31;

/// Parsed summary of a single `PT_LOAD` segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadSegment {
    pub vaddr: u64,
    pub offset: u64,
    pub filesz: u64,
    pub memsz: u64,
    pub flags: u32,
}

/// Parsed ELF64 image metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElfInfo {
    pub entry: u64,
    pub phoff: u64,
    pub phentsize: u16,
    pub phnum: u16,
    pub loads: Vec<LoadSegment>,
    pub interp: Option<Vec<u8>>,
}

/// Inputs used to construct the Linux auxiliary vector.
#[derive(Clone, Copy, Debug)]
pub struct AuxvParams {
    pub phdr: u64,
    pub phent: u64,
    pub phnum: u64,
    pub base: u64,
    pub entry: u64,
    pub uid: u64,
    pub euid: u64,
    pub gid: u64,
    pub egid: u64,
    pub secure: u64,
    pub random_addr: u64,
    pub execfn_addr: u64,
}

/// Build the Linux auxiliary vector as `(key, val)` pairs ending with `AT_NULL`.
pub fn build_auxv(p: &AuxvParams) -> Vec<(u64, u64)> {
    alloc::vec![
        (AT_PHDR, p.phdr),
        (AT_PHENT, p.phent),
        (AT_PHNUM, p.phnum),
        (AT_PAGESZ, PAGE_SIZE),
        (AT_BASE, p.base),
        (AT_FLAGS, 0),
        (AT_ENTRY, p.entry),
        (AT_UID, p.uid),
        (AT_EUID, p.euid),
        (AT_GID, p.gid),
        (AT_EGID, p.egid),
        (AT_SECURE, p.secure),
        (AT_RANDOM, p.random_addr),
        (AT_EXECFN, p.execfn_addr),
        (AT_NULL, 0),
    ]
}

fn read_u16_le(data: &[u8], off: usize) -> Option<u16> {
    let bytes = data.get(off..off + 2)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32_le(data: &[u8], off: usize) -> Option<u32> {
    let bytes = data.get(off..off + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u64_le(data: &[u8], off: usize) -> Option<u64> {
    let bytes = data.get(off..off + 8)?;
    Some(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

/// Parse an ELF64 little-endian AArch64 image header and program headers.
pub fn parse_elf64(data: &[u8]) -> Option<ElfInfo> {
    if data.len() < 64 || data[0..4] != ELF_MAGIC {
        return None;
    }
    if data[4] != ELFCLASS64 || data[5] != ELFDATA2LSB {
        return None;
    }
    if read_u16_le(data, 18)? != EM_AARCH64 {
        return None;
    }
    let entry = read_u64_le(data, 24)?;
    let phoff = read_u64_le(data, 32)?;
    let phentsize = read_u16_le(data, 54)?;
    let phnum = read_u16_le(data, 56)?;
    let mut loads = Vec::new();
    let mut interp = None;

    for i in 0..phnum {
        let base = (phoff as usize).checked_add((i as usize) * (phentsize as usize))?;
        let p_type = read_u32_le(data, base)?;
        let p_flags = read_u32_le(data, base + 4)?;
        let p_offset = read_u64_le(data, base + 8)?;
        let p_vaddr = read_u64_le(data, base + 16)?;
        let p_filesz = read_u64_le(data, base + 32)?;
        let p_memsz = read_u64_le(data, base + 40)?;
        if p_type == PT_LOAD {
            loads.push(LoadSegment {
                vaddr: p_vaddr,
                offset: p_offset,
                filesz: p_filesz,
                memsz: p_memsz,
                flags: p_flags,
            });
        } else if p_type == PT_INTERP {
            let start = p_offset as usize;
            let end = start.checked_add(p_filesz as usize)?;
            let slice = data.get(start..end)?;
            let nul = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
            interp = Some(slice[..nul].to_vec());
        }
    }

    Some(ElfInfo {
        entry,
        phoff,
        phentsize,
        phnum,
        loads,
        interp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auxv_ends_with_at_null_and_has_pagesz() {
        let p = AuxvParams {
            phdr: 0x40_0040,
            phent: 56,
            phnum: 4,
            base: 0,
            entry: 0x40_1000,
            uid: 0,
            euid: 0,
            gid: 0,
            egid: 0,
            secure: 0,
            random_addr: 0x7FFF_0000,
            execfn_addr: 0x7FFF_0020,
        };
        let aux = build_auxv(&p);
        assert_eq!(aux.last(), Some(&(AT_NULL, 0)));
        assert!(aux.contains(&(AT_PAGESZ, PAGE_SIZE)));
        assert!(aux.contains(&(AT_RANDOM, 0x7FFF_0000)));
    }

    #[test]
    fn parse_elf64_rejects_bad_magic() {
        assert_eq!(parse_elf64(b"NOT_AN_ELF"), None);
    }
}
