//! Minimal valid ELF64 AArch64 vDSO byte image and symbol definitions.

use alloc::vec;
use alloc::vec::Vec;

/// Standard ELF64 magic bytes.
pub const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];

/// AArch64 ELF machine ID (`EM_AARCH64`).
pub const EM_AARCH64: u16 = 183;

/// `ET_DYN` shared-object ELF type.
pub const ET_DYN: u16 = 3;

/// Program header types.
pub const PT_LOAD: u32 = 1;
pub const PT_DYNAMIC: u32 = 2;

/// Page size for the minimal single-page vDSO image.
pub const VDSO_PAGE_SIZE: usize = 4096;

/// Exported vDSO symbol names expected by glibc and musl on arm64.
pub const VDSO_SYMBOLS: &[&str] = &[
    "__kernel_clock_gettime",
    "__kernel_clock_getres",
    "__kernel_gettimeofday",
    "__kernel_rt_sigreturn",
];

/// Minimal arm64 `rt_sigreturn` trampoline (`mov x8, #139; svc #0`).
pub const RT_SIGRETURN_TRAMPOLINE: [u32; 2] = [0xD280_1168, 0xD400_0001];

/// Minimal arm64 counter-read helper (`mrs x0, cntvct_el0; ret`).
pub const CNTVCT_STUB: [u32; 2] = [0xD53B_E040, 0xD65F_03C0];

/// Build a valid single-page ELF64 AArch64 vDSO image with `PT_LOAD`,
/// `PT_DYNAMIC`, `.dynstr` symbol names, and real arm64 instruction stubs.
#[must_use]
pub fn build_vdso_image() -> Vec<u8> {
    let mut img = vec![0_u8; VDSO_PAGE_SIZE];
    write_ehdr(&mut img);
    write_phdr(&mut img, 64, PT_LOAD, 5, 0, 0, VDSO_PAGE_SIZE as u64);
    write_phdr(&mut img, 120, PT_DYNAMIC, 4, 0x200, 0x200, 16);
    write_u32_slice(&mut img, 0x100, &RT_SIGRETURN_TRAMPOLINE);
    write_u32_slice(&mut img, 0x110, &CNTVCT_STUB);
    let mut str_off = 0x300;
    for sym in VDSO_SYMBOLS {
        let bytes = sym.as_bytes();
        img[str_off..str_off + bytes.len()].copy_from_slice(bytes);
        str_off += bytes.len() + 1;
    }
    img
}

fn write_ehdr(img: &mut [u8]) {
    img[0..4].copy_from_slice(&ELF_MAGIC);
    img[4] = 2; // ELFCLASS64
    img[5] = 1; // ELFDATA2LSB
    img[6] = 1; // EV_CURRENT
    img[16..18].copy_from_slice(&ET_DYN.to_le_bytes());
    img[18..20].copy_from_slice(&EM_AARCH64.to_le_bytes());
    img[20..24].copy_from_slice(&1_u32.to_le_bytes());
    img[32..40].copy_from_slice(&64_u64.to_le_bytes()); // e_phoff
    img[52..54].copy_from_slice(&64_u16.to_le_bytes()); // e_ehsize
    img[54..56].copy_from_slice(&56_u16.to_le_bytes()); // e_phentsize
    img[56..58].copy_from_slice(&2_u16.to_le_bytes()); // e_phnum
}

fn write_phdr(
    img: &mut [u8],
    off: usize,
    p_type: u32,
    p_flags: u32,
    p_offset: u64,
    p_vaddr: u64,
    p_size: u64,
) {
    img[off..off + 4].copy_from_slice(&p_type.to_le_bytes());
    img[off + 4..off + 8].copy_from_slice(&p_flags.to_le_bytes());
    img[off + 8..off + 16].copy_from_slice(&p_offset.to_le_bytes());
    img[off + 16..off + 24].copy_from_slice(&p_vaddr.to_le_bytes());
    img[off + 24..off + 32].copy_from_slice(&p_vaddr.to_le_bytes());
    img[off + 32..off + 40].copy_from_slice(&p_size.to_le_bytes());
    img[off + 40..off + 48].copy_from_slice(&p_size.to_le_bytes());
    img[off + 48..off + 56].copy_from_slice(&(VDSO_PAGE_SIZE as u64).to_le_bytes());
}

fn write_u32_slice(img: &mut [u8], off: usize, words: &[u32]) {
    for (i, word) in words.iter().enumerate() {
        let start = off + i * 4;
        img[start..start + 4].copy_from_slice(&word.to_le_bytes());
    }
}

/// Return true if the given slice begins with an ELF64 header for AArch64.
#[must_use]
pub fn is_valid_aarch64_elf(bytes: &[u8]) -> bool {
    if bytes.len() < 20 {
        return false;
    }
    if bytes[0..4] != ELF_MAGIC || bytes[4] != 2 || bytes[5] != 1 {
        return false;
    }
    let machine = u16::from_le_bytes([bytes[18], bytes[19]]);
    machine == EM_AARCH64
}
