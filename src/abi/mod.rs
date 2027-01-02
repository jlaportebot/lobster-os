//! Linux arm64 System Call ABI (`src/abi/*`).
//!
//! Provides generated Linux arm64 syscall numbers (`nr`), errno codes and
//! restart rules (`errno`), `#[repr(C)]` UAPI layouts verified against the
//! host Pi 5 Linux headers (`types`), the typed dispatch table (`table`), and
//! thin handler modules for all 7 syscall groups.

pub mod errno;
pub mod files;
pub mod nr;
pub mod proc;
pub mod procfs;
pub mod signal;
pub mod sys;
pub mod table;
pub mod tty;
pub mod types;
pub mod vdso;
pub mod wait;

use self::errno::Errno;
use self::nr::MAX_SYSCALL_NR;
use self::table::{dispatch_from_table, SyscallCtx, SyscallEntry};

/// Build the full Linux arm64 syscall dispatch table.
#[must_use]
pub fn build_table() -> [Option<SyscallEntry>; MAX_SYSCALL_NR] {
    let mut table = [None; MAX_SYSCALL_NR];
    files::register(&mut table);
    proc::register(&mut table);
    signal::register(&mut table);
    wait::register(&mut table);
    sys::register(&mut table);
    table
}

/// Dispatch a Linux arm64 syscall by number through the default table.
pub fn dispatch(ctx: &mut SyscallCtx, nr: usize, args: [u64; 6]) -> Result<u64, Errno> {
    let table = build_table();
    dispatch_from_table(&table, ctx, nr, args)
}

#[cfg(test)]
mod tests {
    use super::errno::{resolve_restart, Errno, RestartAction};
    use super::files::{validate_dup3_flags, validate_open_flags, O_CLOEXEC};
    use super::nr::*;
    use super::proc::{parse_futex_op, FUTEX_PRIVATE_FLAG, FUTEX_WAIT, FUTEX_WAKE};
    use super::table::{format_missing_syscalls, format_trace_line, reset_missing_syscalls};
    use super::types::hwcap;
    use super::vdso::{RT_SIGRETURN_TRAMPOLINE, VDSO_SYMBOLS};
    use super::*;

    #[test]
    fn generated_arm64_syscall_numbers_match_linux() {
        assert_eq!(SYS_OPENAT, 56);
        assert_eq!(SYS_CLOSE, 57);
        assert_eq!(SYS_READ, 63);
        assert_eq!(SYS_WRITE, 64);
        assert_eq!(SYS_EXIT, 93);
        assert_eq!(SYS_EXIT_GROUP, 94);
        assert_eq!(SYS_FUTEX, 98);
        assert_eq!(SYS_CLONE, 220);
        assert_eq!(SYS_EXECVE, 221);
        assert_eq!(SYS_MMAP, 222);
        assert_eq!(SYS_WAIT4, 260);
        assert_eq!(SYS_CLONE3, 435);
        assert_eq!(LOBSTER_SYSCALL_BASE, 0x1000);
    }

    #[test]
    fn unknown_syscall_returns_enosys_and_records_counter() {
        reset_missing_syscalls();
        let mut ctx = SyscallCtx::new(42, 42, "busybox");
        let res = dispatch(&mut ctx, 469, [0; 6]);
        assert_eq!(res, Err(Errno::ENOSYS));
        let text = format_missing_syscalls();
        assert!(text.contains("469 "));
        assert!(text.contains(" 1\n"));
    }

    #[test]
    fn unknown_flags_return_einval() {
        assert_eq!(validate_open_flags(1 << 40), Err(Errno::EINVAL));
        assert_eq!(validate_dup3_flags(1 << 30), Err(Errno::EINVAL));
        assert_eq!(validate_dup3_flags(O_CLOEXEC), Ok(()));
        assert_eq!(parse_futex_op(FUTEX_WAIT | FUTEX_PRIVATE_FLAG), Ok(FUTEX_WAIT));
        assert_eq!(parse_futex_op(FUTEX_WAKE | FUTEX_PRIVATE_FLAG), Ok(FUTEX_WAKE));
        assert_eq!(parse_futex_op(99), Err(Errno::EINVAL));
    }

    #[test]
    fn erestartsys_obeys_sa_restart() {
        assert_eq!(
            resolve_restart(Errno::ERESTARTSYS, true),
            RestartAction::Restart
        );
        assert_eq!(
            resolve_restart(Errno::ERESTARTSYS, false),
            RestartAction::Return(Errno::EINTR)
        );
        assert_eq!(
            resolve_restart(Errno::ERESTARTNOINTR, false),
            RestartAction::Restart
        );
    }

    #[test]
    fn cortex_a76_hwcap_excludes_sve_pac_bti() {
        assert_ne!(hwcap::CORTEX_A76 & hwcap::ATOMICS, 0);
        assert_ne!(hwcap::CORTEX_A76 & hwcap::CRC32, 0);
        assert_ne!(hwcap::CORTEX_A76 & hwcap::ASIMDDP, 0);
        assert_eq!(hwcap::CORTEX_A76 & hwcap::SVE, 0);
        assert_eq!(hwcap::CORTEX_A76 & hwcap::PACA, 0);
        assert_eq!(hwcap::CORTEX_A76 & hwcap::PACG, 0);
        assert_eq!(hwcap::CORTEX_A76_2, 0);
    }

    #[test]
    fn trace_line_and_vdso_exports_are_valid() {
        let line = format_trace_line(
            7,
            "getpid",
            [0; 6],
            [table::ArgKind::None; 6],
            Ok(7),
        );
        assert_eq!(line, "[pid 7] getpid() = 7");
        assert!(VDSO_SYMBOLS.contains(&"__kernel_clock_gettime"));
        assert!(VDSO_SYMBOLS.contains(&"__kernel_rt_sigreturn"));
        assert_eq!(RT_SIGRETURN_TRAMPOLINE[1], 0xD400_0001);
    }

    #[test]
    fn getpid_and_gettid_return_context_ids() {
        let mut ctx = SyscallCtx::new(123, 456, "init");
        assert_eq!(dispatch(&mut ctx, SYS_GETPID, [0; 6]), Ok(123));
        assert_eq!(dispatch(&mut ctx, SYS_GETTID, [0; 6]), Ok(456));
    }
}
