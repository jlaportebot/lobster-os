//! User-space memory access using `ldtr`/`sttr` with PAN enabled and an
//! `.extable` fixup table on AArch64, plus host-testable fallbacks.

/// Kernel error returned when a user pointer faults unrecoverably.
pub const EFAULT: isize = -14;

/// Entry in the kernel `.extable` exception fixup table.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ExtableEntry {
    /// Address of the faulting instruction (`ldtr`/`sttr`).
    pub insn: u64,
    /// Address to jump to on unrecoverable fault.
    pub fixup: u64,
}

/// Copy `dst.len()` bytes from user address `src` into `dst`.
#[cfg(target_arch = "aarch64")]
pub fn copy_from_user(dst: &mut [u8], src: u64) -> Result<(), isize> {
    let len = dst.len();
    for i in 0..len {
        let mut byte: u8 = 0;
        let mut err: isize = 0;
        // SAFETY: `ldtrb` performs an unprivileged load honoring PAN. If the
        // access faults, the trap handler resolves it via `mm::fault` or
        // redirects PC to the `.extable` fixup label which sets `err = EFAULT`.
        unsafe {
            core::arch::asm!(
                "1: ldtrb {val:w}, [{addr}]",
                "b 3f",
                "2: mov {err}, {efault}",
                "3:",
                ".pushsection .extable, \"a\"",
                ".quad 1b, 2b",
                ".popsection",
                addr = in(reg) src.wrapping_add(i as u64),
                val = inout(reg) byte,
                err = inout(reg) err,
                efault = const EFAULT,
                options(nostack),
            );
        }
        if err != 0 {
            return Err(err);
        }
        dst[i] = byte;
    }
    Ok(())
}

/// Copy `src.len()` bytes from `src` into user address `dst`.
#[cfg(target_arch = "aarch64")]
pub fn copy_to_user(dst: u64, src: &[u8]) -> Result<(), isize> {
    for (i, &byte) in src.iter().enumerate() {
        let mut err: isize = 0;
        // SAFETY: `sttrb` performs an unprivileged store honoring PAN. Faults
        // go through `mm::fault` or `.extable` fixup returning `EFAULT`.
        unsafe {
            core::arch::asm!(
                "1: sttrb {val:w}, [{addr}]",
                "b 3f",
                "2: mov {err}, {efault}",
                "3:",
                ".pushsection .extable, \"a\"",
                ".quad 1b, 2b",
                ".popsection",
                addr = in(reg) dst.wrapping_add(i as u64),
                val = in(reg) byte,
                err = inout(reg) err,
                efault = const EFAULT,
                options(nostack),
            );
        }
        if err != 0 {
            return Err(err);
        }
    }
    Ok(())
}

/// Zero `len` bytes at user address `dst`.
#[cfg(target_arch = "aarch64")]
pub fn clear_user(dst: u64, len: usize) -> Result<(), isize> {
    for i in 0..len {
        let mut err: isize = 0;
        // SAFETY: `sttrb` performs an unprivileged zero store with `.extable` fixup.
        unsafe {
            core::arch::asm!(
                "1: sttrb wzr, [{addr}]",
                "b 3f",
                "2: mov {err}, {efault}",
                "3:",
                ".pushsection .extable, \"a\"",
                ".quad 1b, 2b",
                ".popsection",
                addr = in(reg) dst.wrapping_add(i as u64),
                err = inout(reg) err,
                efault = const EFAULT,
                options(nostack),
            );
        }
        if err != 0 {
            return Err(err);
        }
    }
    Ok(())
}

/// Host fallback for `copy_from_user`.
#[cfg(not(target_arch = "aarch64"))]
pub fn copy_from_user(dst: &mut [u8], src: u64) -> Result<(), isize> {
    if src == 0 && !dst.is_empty() {
        return Err(EFAULT);
    }
    dst.fill(0);
    Ok(())
}

/// Host fallback for `copy_to_user`.
#[cfg(not(target_arch = "aarch64"))]
pub fn copy_to_user(dst: u64, src: &[u8]) -> Result<(), isize> {
    if dst == 0 && !src.is_empty() {
        return Err(EFAULT);
    }
    Ok(())
}

/// Host fallback for `clear_user`.
#[cfg(not(target_arch = "aarch64"))]
pub fn clear_user(dst: u64, len: usize) -> Result<(), isize> {
    if dst == 0 && len > 0 {
        return Err(EFAULT);
    }
    Ok(())
}

/// Look up a faulting kernel instruction address in the `.extable` section.
/// Returns the fixup address if `fault_pc` matches a `uaccess` instruction.
#[cfg(target_arch = "aarch64")]
pub fn find_extable_fixup(fault_pc: u64) -> Option<u64> {
    extern "C" {
        static __extable_start: ExtableEntry;
        static __extable_end: ExtableEntry;
    }
    // SAFETY: `__extable_start` and `__extable_end` are linker-defined symbols
    // bounding a contiguous read-only array of `ExtableEntry` structs.
    unsafe {
        let mut cur = core::ptr::addr_of!(__extable_start);
        let end = core::ptr::addr_of!(__extable_end);
        while cur < end {
            let entry = *cur;
            if entry.insn == fault_pc {
                return Some(entry.fixup);
            }
            cur = cur.add(1);
        }
    }
    None
}

/// Host fallback for `find_extable_fixup`.
#[cfg(not(target_arch = "aarch64"))]
pub fn find_extable_fixup(_fault_pc: u64) -> Option<u64> {
    None
}
