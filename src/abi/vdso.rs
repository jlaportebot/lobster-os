//! Minimal arm64 ELF vDSO metadata and symbol definitions.

/// Standard ELF64 magic bytes.
pub const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];

/// AArch64 ELF machine ID (`EM_AARCH64`).
pub const EM_AARCH64: u16 = 183;

/// Exported vDSO symbol names expected by glibc and musl on arm64.
pub const VDSO_SYMBOLS: &[&str] = &[
    "__kernel_clock_gettime",
    "__kernel_clock_getres",
    "__kernel_gettimeofday",
    "__kernel_rt_sigreturn",
];

/// Minimal arm64 `rt_sigreturn` trampoline (`mov x8, #139; svc #0`).
pub const RT_SIGRETURN_TRAMPOLINE: [u32; 2] = [0xD280_1168, 0xD400_0001];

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
