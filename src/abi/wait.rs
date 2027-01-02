//! Group 4: Waiting, polling, epoll, pipes, eventfd/timerfd/signalfd, and clocks.

use super::errno::Errno;
use super::nr::*;
use super::table::{ArgKind, SyscallCtx, SyscallEntry};

/// Default Linux pipe buffer capacity (64 KiB).
pub const DEFAULT_PIPE_CAPACITY: usize = 65_536;

/// `pipe2` / `eventfd2` / `epoll_create1` flags.
pub const EPOLL_CLOEXEC: u64 = 0o2000000;
pub const EFD_SEMAPHORE: u64 = 0x1;
pub const EFD_NONBLOCK: u64 = 0o4000;
pub const EFD_CLOEXEC: u64 = 0o2000000;
pub const O_NONBLOCK: u64 = 0o4000;
pub const O_CLOEXEC: u64 = 0o2000000;

/// Linux `clockid_t` values.
pub const CLOCK_REALTIME: i32 = 0;
pub const CLOCK_MONOTONIC: i32 = 1;
pub const CLOCK_PROCESS_CPUTIME_ID: i32 = 2;
pub const CLOCK_THREAD_CPUTIME_ID: i32 = 3;
pub const CLOCK_MONOTONIC_RAW: i32 = 4;
pub const CLOCK_REALTIME_COARSE: i32 = 5;
pub const CLOCK_MONOTONIC_COARSE: i32 = 6;
pub const CLOCK_BOOTTIME: i32 = 7;

/// Validate `epoll_create1` flags.
pub fn validate_epoll_create_flags(flags: u64) -> Result<(), Errno> {
    if flags & !EPOLL_CLOEXEC != 0 {
        return Err(Errno::EINVAL);
    }
    Ok(())
}

/// Validate `pipe2` flags.
pub fn validate_pipe2_flags(flags: u64) -> Result<(), Errno> {
    if flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
        return Err(Errno::EINVAL);
    }
    Ok(())
}

/// Validate `eventfd2` flags.
pub fn validate_eventfd_flags(flags: u64) -> Result<(), Errno> {
    if flags & !(EFD_SEMAPHORE | EFD_NONBLOCK | EFD_CLOEXEC) != 0 {
        return Err(Errno::EINVAL);
    }
    Ok(())
}

/// Validate `clockid_t`.
pub fn validate_clock_id(clock_id: i32) -> Result<(), Errno> {
    match clock_id {
        CLOCK_REALTIME
        | CLOCK_MONOTONIC
        | CLOCK_PROCESS_CPUTIME_ID
        | CLOCK_THREAD_CPUTIME_ID
        | CLOCK_MONOTONIC_RAW
        | CLOCK_REALTIME_COARSE
        | CLOCK_MONOTONIC_COARSE
        | CLOCK_BOOTTIME => Ok(()),
        _ => Err(Errno::EINVAL),
    }
}

fn sys_epoll_create1(_ctx: &mut SyscallCtx, args: [u64; 6]) -> Result<u64, Errno> {
    validate_epoll_create_flags(args[0])?;
    Err(Errno::ENOSYS)
}

fn sys_pipe2(_ctx: &mut SyscallCtx, args: [u64; 6]) -> Result<u64, Errno> {
    validate_pipe2_flags(args[1])?;
    Err(Errno::ENOSYS)
}

fn sys_eventfd2(_ctx: &mut SyscallCtx, args: [u64; 6]) -> Result<u64, Errno> {
    validate_eventfd_flags(args[1])?;
    Err(Errno::ENOSYS)
}

fn sys_clock_gettime(_ctx: &mut SyscallCtx, args: [u64; 6]) -> Result<u64, Errno> {
    validate_clock_id(args[0] as i32)?;
    Err(Errno::ENOSYS)
}

fn sys_unimpl(_ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Err(Errno::ENOSYS)
}

/// Register Group 4 wait/epoll/pipe/clock handlers into the dispatch table.
pub fn register(table: &mut [Option<SyscallEntry>; MAX_SYSCALL_NR]) {
    let entries: &[(usize, SyscallEntry)] = &[
        (
            SYS_EPOLL_CREATE1,
            SyscallEntry {
                handler: sys_epoll_create1,
                name: "epoll_create1",
                arg_kinds: [
                    ArgKind::Flags,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_PIPE2,
            SyscallEntry {
                handler: sys_pipe2,
                name: "pipe2",
                arg_kinds: [
                    ArgKind::Ptr,
                    ArgKind::Flags,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_EVENTFD2,
            SyscallEntry {
                handler: sys_eventfd2,
                name: "eventfd2",
                arg_kinds: [
                    ArgKind::UInt,
                    ArgKind::Flags,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_CLOCK_GETTIME,
            SyscallEntry {
                handler: sys_clock_gettime,
                name: "clock_gettime",
                arg_kinds: [
                    ArgKind::Int,
                    ArgKind::Ptr,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_PPOLL,
            SyscallEntry {
                handler: sys_unimpl,
                name: "ppoll",
                arg_kinds: [
                    ArgKind::Ptr,
                    ArgKind::UInt,
                    ArgKind::Ptr,
                    ArgKind::Ptr,
                    ArgKind::UInt,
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
