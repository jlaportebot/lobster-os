//! Group 2: Process, thread, credential, and futex syscalls.

use super::errno::Errno;
use super::nr::*;
use super::table::{ArgKind, SyscallCtx, SyscallEntry};

/// Linux `futex` operation codes (masked with `FUTEX_CMD_MASK`).
pub const FUTEX_WAIT: u32 = 0;
pub const FUTEX_WAKE: u32 = 1;
pub const FUTEX_REQUEUE: u32 = 3;
pub const FUTEX_CMP_REQUEUE: u32 = 4;
pub const FUTEX_WAIT_BITSET: u32 = 9;
pub const FUTEX_WAKE_BITSET: u32 = 10;
pub const FUTEX_PRIVATE_FLAG: u32 = 128;
pub const FUTEX_CLOCK_REALTIME: u32 = 256;
pub const FUTEX_CMD_MASK: u32 = !(FUTEX_PRIVATE_FLAG | FUTEX_CLOCK_REALTIME);
pub const FUTEX_BITSET_MATCH_ANY: u32 = u32::MAX;

/// Validate `futex` operation bits; unknown operations return `-EINVAL`.
pub fn parse_futex_op(raw_op: u32) -> Result<u32, Errno> {
    let cmd = raw_op & FUTEX_CMD_MASK;
    match cmd {
        FUTEX_WAIT
        | FUTEX_WAKE
        | FUTEX_REQUEUE
        | FUTEX_CMP_REQUEUE
        | FUTEX_WAIT_BITSET
        | FUTEX_WAKE_BITSET => Ok(cmd),
        _ => Err(Errno::EINVAL),
    }
}

fn sys_getpid(ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Ok(ctx.pid)
}

fn sys_gettid(ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Ok(ctx.tid)
}

fn sys_getuid(ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Ok(u64::from(ctx.uid))
}

fn sys_geteuid(ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Ok(u64::from(ctx.euid))
}

fn sys_getgid(ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Ok(u64::from(ctx.gid))
}

fn sys_getegid(ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Ok(u64::from(ctx.egid))
}

fn sys_rseq(_ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Err(Errno::ENOSYS)
}

fn sys_futex(_ctx: &mut SyscallCtx, args: [u64; 6]) -> Result<u64, Errno> {
    let _cmd = parse_futex_op(args[1] as u32)?;
    Err(Errno::ENOSYS)
}

fn sys_unimpl(_ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Err(Errno::ENOSYS)
}

/// Register Group 2 process/thread/futex handlers into the dispatch table.
pub fn register(table: &mut [Option<SyscallEntry>; MAX_SYSCALL_NR]) {
    let no_args = [ArgKind::None; 6];
    let entries: &[(usize, SyscallEntry)] = &[
        (
            SYS_GETPID,
            SyscallEntry {
                handler: sys_getpid,
                name: "getpid",
                arg_kinds: no_args,
            },
        ),
        (
            SYS_GETTID,
            SyscallEntry {
                handler: sys_gettid,
                name: "gettid",
                arg_kinds: no_args,
            },
        ),
        (
            SYS_GETUID,
            SyscallEntry {
                handler: sys_getuid,
                name: "getuid",
                arg_kinds: no_args,
            },
        ),
        (
            SYS_GETEUID,
            SyscallEntry {
                handler: sys_geteuid,
                name: "geteuid",
                arg_kinds: no_args,
            },
        ),
        (
            SYS_GETGID,
            SyscallEntry {
                handler: sys_getgid,
                name: "getgid",
                arg_kinds: no_args,
            },
        ),
        (
            SYS_GETEGID,
            SyscallEntry {
                handler: sys_getegid,
                name: "getegid",
                arg_kinds: no_args,
            },
        ),
        (
            SYS_FUTEX,
            SyscallEntry {
                handler: sys_futex,
                name: "futex",
                arg_kinds: [
                    ArgKind::Ptr,
                    ArgKind::Flags,
                    ArgKind::UInt,
                    ArgKind::Ptr,
                    ArgKind::Ptr,
                    ArgKind::UInt,
                ],
            },
        ),
        (
            SYS_CLONE,
            SyscallEntry {
                handler: sys_unimpl,
                name: "clone",
                arg_kinds: [
                    ArgKind::Flags,
                    ArgKind::Ptr,
                    ArgKind::Ptr,
                    ArgKind::Ptr,
                    ArgKind::Ptr,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_CLONE3,
            SyscallEntry {
                handler: sys_unimpl,
                name: "clone3",
                arg_kinds: [
                    ArgKind::Ptr,
                    ArgKind::UInt,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_RSEQ,
            SyscallEntry {
                handler: sys_rseq,
                name: "rseq",
                arg_kinds: [
                    ArgKind::Ptr,
                    ArgKind::UInt,
                    ArgKind::Flags,
                    ArgKind::Hex,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
    ];
    for &(nr, entry) in entries {
        if nr < MAX_SYSCALL_NR {
            table[nr] = Some(entry);
        }
    }
}
