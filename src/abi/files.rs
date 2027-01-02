//! Group 1: File, directory, and descriptor syscalls.

use super::errno::Errno;
use super::nr::*;
use super::table::{ArgKind, SyscallCtx, SyscallEntry};

/// Known `openat` flags accepted by the kernel.
pub const O_ACCMODE: u64 = 0o3;
pub const O_CREAT: u64 = 0o100;
pub const O_EXCL: u64 = 0o200;
pub const O_NOCTTY: u64 = 0o400;
pub const O_TRUNC: u64 = 0o1000;
pub const O_APPEND: u64 = 0o2000;
pub const O_NONBLOCK: u64 = 0o4000;
pub const O_DSYNC: u64 = 0o10000;
pub const O_DIRECTORY: u64 = 0o40000;
pub const O_NOFOLLOW: u64 = 0o100000;
pub const O_CLOEXEC: u64 = 0o2000000;
pub const O_PATH: u64 = 0o10000000;
pub const O_TMPFILE: u64 = 0o20040000;

const VALID_OPEN_FLAGS: u64 = O_ACCMODE
    | O_CREAT
    | O_EXCL
    | O_NOCTTY
    | O_TRUNC
    | O_APPEND
    | O_NONBLOCK
    | O_DSYNC
    | O_DIRECTORY
    | O_NOFOLLOW
    | O_CLOEXEC
    | O_PATH
    | O_TMPFILE;

/// Validate `openat`/`openat2` flags; unknown bits yield `-EINVAL`.
pub fn validate_open_flags(flags: u64) -> Result<(), Errno> {
    if flags & !VALID_OPEN_FLAGS != 0 {
        return Err(Errno::EINVAL);
    }
    Ok(())
}

/// Validate `dup3` flags (only `O_CLOEXEC` is valid).
pub fn validate_dup3_flags(flags: u64) -> Result<(), Errno> {
    if flags & !O_CLOEXEC != 0 {
        return Err(Errno::EINVAL);
    }
    Ok(())
}

fn sys_openat(_ctx: &mut SyscallCtx, args: [u64; 6]) -> Result<u64, Errno> {
    validate_open_flags(args[2])?;
    Err(Errno::ENOSYS)
}

fn sys_dup3(_ctx: &mut SyscallCtx, args: [u64; 6]) -> Result<u64, Errno> {
    if args[0] == args[1] {
        return Err(Errno::EINVAL);
    }
    validate_dup3_flags(args[2])?;
    Err(Errno::ENOSYS)
}

fn sys_xattr_unsupported(_ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Err(Errno::EOPNOTSUPP)
}

fn sys_unimpl(_ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Err(Errno::ENOSYS)
}

/// Register Group 1 file/descriptor handlers into the dispatch table.
pub fn register(table: &mut [Option<SyscallEntry>; MAX_SYSCALL_NR]) {
    let entries: &[(usize, SyscallEntry)] = &[
        (
            SYS_OPENAT,
            SyscallEntry {
                handler: sys_openat,
                name: "openat",
                arg_kinds: [
                    ArgKind::Fd,
                    ArgKind::Path,
                    ArgKind::Flags,
                    ArgKind::UInt,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_OPENAT2,
            SyscallEntry {
                handler: sys_unimpl,
                name: "openat2",
                arg_kinds: [
                    ArgKind::Fd,
                    ArgKind::Path,
                    ArgKind::Ptr,
                    ArgKind::UInt,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_CLOSE,
            SyscallEntry {
                handler: sys_unimpl,
                name: "close",
                arg_kinds: [
                    ArgKind::Fd,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_CLOSE_RANGE,
            SyscallEntry {
                handler: sys_unimpl,
                name: "close_range",
                arg_kinds: [
                    ArgKind::UInt,
                    ArgKind::UInt,
                    ArgKind::Flags,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_READ,
            SyscallEntry {
                handler: sys_unimpl,
                name: "read",
                arg_kinds: [
                    ArgKind::Fd,
                    ArgKind::Ptr,
                    ArgKind::UInt,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_WRITE,
            SyscallEntry {
                handler: sys_unimpl,
                name: "write",
                arg_kinds: [
                    ArgKind::Fd,
                    ArgKind::Ptr,
                    ArgKind::UInt,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_DUP3,
            SyscallEntry {
                handler: sys_dup3,
                name: "dup3",
                arg_kinds: [
                    ArgKind::Fd,
                    ArgKind::Fd,
                    ArgKind::Flags,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_GETXATTR,
            SyscallEntry {
                handler: sys_xattr_unsupported,
                name: "getxattr",
                arg_kinds: [
                    ArgKind::Path,
                    ArgKind::Path,
                    ArgKind::Ptr,
                    ArgKind::UInt,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_SETXATTR,
            SyscallEntry {
                handler: sys_xattr_unsupported,
                name: "setxattr",
                arg_kinds: [
                    ArgKind::Path,
                    ArgKind::Path,
                    ArgKind::Ptr,
                    ArgKind::UInt,
                    ArgKind::Flags,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_LISTXATTR,
            SyscallEntry {
                handler: sys_xattr_unsupported,
                name: "listxattr",
                arg_kinds: [
                    ArgKind::Path,
                    ArgKind::Ptr,
                    ArgKind::UInt,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_REMOVEXATTR,
            SyscallEntry {
                handler: sys_xattr_unsupported,
                name: "removexattr",
                arg_kinds: [
                    ArgKind::Path,
                    ArgKind::Path,
                    ArgKind::None,
                    ArgKind::None,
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
