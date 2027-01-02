//! Group 3: Signal delivery, masks, and Linux arm64 `rt_sigframe` helpers.

use super::errno::Errno;
use super::nr::*;
use super::table::{ArgKind, SyscallCtx, SyscallEntry};
use super::types::{FpsimdContext, SigInfo, UContext};

/// Standard Linux arm64 signal numbers.
pub const SIGHUP: i32 = 1;
pub const SIGINT: i32 = 2;
pub const SIGQUIT: i32 = 3;
pub const SIGILL: i32 = 4;
pub const SIGKILL: i32 = 9;
pub const SIGSEGV: i32 = 11;
pub const SIGPIPE: i32 = 13;
pub const SIGALRM: i32 = 14;
pub const SIGTERM: i32 = 15;
pub const SIGCHLD: i32 = 17;
pub const SIGCONT: i32 = 18;
pub const SIGSTOP: i32 = 19;
pub const SIGTSTP: i32 = 20;
pub const SIGTTIN: i32 = 21;
pub const SIGTTOU: i32 = 22;
pub const SIGWINCH: i32 = 28;
pub const SIGRTMIN: i32 = 32;
pub const SIGRTMAX: i32 = 64;

/// `sa_flags` bits.
pub const SA_SIGINFO: u64 = 0x0000_0004;
pub const SA_ONSTACK: u64 = 0x0800_0000;
pub const SA_RESTART: u64 = 0x1000_0000;
pub const SA_NODEFER: u64 = 0x4000_0000;
pub const SA_RESETHAND: u64 = 0x8000_0000;

/// Linux arm64 `rt_sigframe` pushed onto the user stack on signal delivery.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RtSigFrame {
    pub info: SigInfo,
    pub uc: UContext,
    pub fp: FpsimdContext,
}

impl Default for RtSigFrame {
    fn default() -> Self {
        Self {
            info: SigInfo::default(),
            uc: UContext::default(),
            fp: FpsimdContext::default(),
        }
    }
}

/// Validate a signal number (`1..=64`).
pub fn validate_signum(signum: i32) -> Result<(), Errno> {
    if !(1..=SIGRTMAX).contains(&signum) {
        return Err(Errno::EINVAL);
    }
    Ok(())
}

fn sys_rt_sigaction(_ctx: &mut SyscallCtx, args: [u64; 6]) -> Result<u64, Errno> {
    let signum = args[0] as i32;
    validate_signum(signum)?;
    if signum == SIGKILL || signum == SIGSTOP {
        return Err(Errno::EINVAL);
    }
    Err(Errno::ENOSYS)
}

fn sys_unimpl(_ctx: &mut SyscallCtx, _args: [u64; 6]) -> Result<u64, Errno> {
    Err(Errno::ENOSYS)
}

/// Register Group 3 signal handlers into the dispatch table.
pub fn register(table: &mut [Option<SyscallEntry>; MAX_SYSCALL_NR]) {
    let entries: &[(usize, SyscallEntry)] = &[
        (
            SYS_RT_SIGACTION,
            SyscallEntry {
                handler: sys_rt_sigaction,
                name: "rt_sigaction",
                arg_kinds: [
                    ArgKind::Int,
                    ArgKind::Ptr,
                    ArgKind::Ptr,
                    ArgKind::UInt,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_RT_SIGPROCMASK,
            SyscallEntry {
                handler: sys_unimpl,
                name: "rt_sigprocmask",
                arg_kinds: [
                    ArgKind::Int,
                    ArgKind::Ptr,
                    ArgKind::Ptr,
                    ArgKind::UInt,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_RT_SIGRETURN,
            SyscallEntry {
                handler: sys_unimpl,
                name: "rt_sigreturn",
                arg_kinds: [ArgKind::None; 6],
            },
        ),
        (
            SYS_KILL,
            SyscallEntry {
                handler: sys_unimpl,
                name: "kill",
                arg_kinds: [
                    ArgKind::Int,
                    ArgKind::Int,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_TKILL,
            SyscallEntry {
                handler: sys_unimpl,
                name: "tkill",
                arg_kinds: [
                    ArgKind::Int,
                    ArgKind::Int,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                    ArgKind::None,
                ],
            },
        ),
        (
            SYS_TGKILL,
            SyscallEntry {
                handler: sys_unimpl,
                name: "tgkill",
                arg_kinds: [
                    ArgKind::Int,
                    ArgKind::Int,
                    ArgKind::Int,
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
