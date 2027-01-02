//! Group 6: System information syscalls (`uname`, `sysinfo`, `getrandom`, etc.).

use super::errno::Errno;
use super::nr::*;
use super::table::{ArgKind, SyscallCtx, SyscallEntry};
use super::types::UtsName;

/// Linux release string advertised to musl/glibc/Alpine programs.
pub const UTS_SYSNAME: &str = "Linux";
pub const UTS_NODENAME: &str = "lobster";
pub const UTS_RELEASE: &str = "6.12.0-lobster";
pub const UTS_VERSION: &str = "#1 SMP LobsterOS";
pub const UTS_MACHINE: &str = "aarch64";

fn copy_cstr(dst: &mut [u8; 65], s: &str) {
    let bytes = s.as_bytes();
    let len = bytes.len().min(dst.len() - 1);
    dst[..len].copy_from_slice(&bytes[..len]);
    dst[len] = 0;
}

/// Build the default Linux arm64 `struct utsname`.
#[must_use]
pub fn default_utsname() -> UtsName {
    let mut u = UtsName::default();
    copy_cstr(&mut u.sysname, UTS_SYSNAME);
    copy_cstr(&mut u.nodename, UTS_NODENAME);
    copy_cstr(&mut u.release, UTS_RELEASE);
    copy_cstr(&mut u.version, UTS_VERSION);
    copy_cstr(&mut u.machine, UTS_MACHINE);
    u
}

fn sys_unimpl(_ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Err(Errno::ENOSYS)
}

/// Register Group 6 system handlers into the dispatch table.
pub fn register(table: &mut [Option<SyscallEntry>; MAX_SYSCALL_NR]) {
    let entries: &[(usize, SyscallEntry)] = &[
        (
            SYS_UNAME,
            SyscallEntry {
                handler: sys_unimpl,
                name: "uname",
                arg_kinds: [
                    ArgKind::Ptr,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_SYSINFO,
            SyscallEntry {
                handler: sys_unimpl,
                name: "sysinfo",
                arg_kinds: [
                    ArgKind::Ptr,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_GETRANDOM,
            SyscallEntry {
                handler: sys_unimpl,
                name: "getrandom",
                arg_kinds: [
                    ArgKind::Ptr,
                    ArgKind::UInt,
                    ArgKind::Flags,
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
