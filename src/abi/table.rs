//! Typed Linux arm64 syscall dispatch table, missing-syscall tracking, and tracing.

use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::errno::Errno;
use super::nr::{syscall_name, MAX_SYSCALL_NR};

/// Argument kind metadata used by the built-in `strace`-style tracer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArgKind {
    None,
    Fd,
    Int,
    UInt,
    Hex,
    Ptr,
    Path,
    Flags,
}

/// Thin per-call execution context passed to every syscall handler.
#[derive(Clone, Debug)]
pub struct SyscallCtx {
    pub pid: u64,
    pub tid: u64,
    pub uid: u32,
    pub gid: u32,
    pub euid: u32,
    pub egid: u32,
    pub comm: [u8; 16],
    pub comm_len: usize,
    pub trace_enabled: bool,
    pub sa_restart: bool,
}

impl SyscallCtx {
    /// Construct a context for a process/thread.
    #[must_use]
    pub fn new(pid: u64, tid: u64, name: &str) -> Self {
        let mut comm = [0_u8; 16];
        let bytes = name.as_bytes();
        let len = bytes.len().min(comm.len());
        comm[..len].copy_from_slice(&bytes[..len]);
        Self {
            pid,
            tid,
            uid: 0,
            gid: 0,
            euid: 0,
            egid: 0,
            comm,
            comm_len: len,
            trace_enabled: false,
            sa_restart: true,
        }
    }

    /// Process name as UTF-8.
    #[must_use]
    pub fn comm_str(&self) -> &str {
        core::str::from_utf8(&self.comm[..self.comm_len]).unwrap_or("unknown")
    }
}

/// Function pointer type for all Linux arm64 syscall handlers.
pub type SyscallHandler = fn(&mut SyscallCtx, [u64; 6]) -> Result<u64, Errno>;

/// Single entry in the typed syscall dispatch table.
#[derive(Clone, Copy)]
pub struct SyscallEntry {
    pub handler: SyscallHandler,
    pub name: &'static str,
    pub arg_kinds: [ArgKind; 6],
}

/// Per-syscall missing/ENOSYS counters exposed via `/proc/lobster/missing_syscalls`.
static MISSING_COUNTS: [AtomicU64; MAX_SYSCALL_NR] = [const { AtomicU64::new(0) }; MAX_SYSCALL_NR];
static MISSING_LOGGED: [AtomicBool; MAX_SYSCALL_NR] =
    [const { AtomicBool::new(false) }; MAX_SYSCALL_NR];

/// Record an unknown or unimplemented syscall; returns `true` on first use.
pub fn record_missing_syscall(nr: usize, comm: &str) -> bool {
    if nr >= MAX_SYSCALL_NR {
        return false;
    }
    MISSING_COUNTS[nr].fetch_add(1, Ordering::Relaxed);
    let was_logged = MISSING_LOGGED[nr].swap(true, Ordering::Relaxed);
    if !was_logged {
        let _ = (nr, comm, syscall_name(nr));
    }
    !was_logged
}

/// Return the missing-call count for `nr`.
#[must_use]
pub fn missing_count(nr: usize) -> u64 {
    if nr >= MAX_SYSCALL_NR {
        return 0;
    }
    MISSING_COUNTS[nr].load(Ordering::Relaxed)
}

/// Format `/proc/lobster/missing_syscalls` with one line per missing syscall.
#[must_use]
pub fn format_missing_syscalls() -> String {
    let mut out = String::new();
    for nr in 0..MAX_SYSCALL_NR {
        let count = MISSING_COUNTS[nr].load(Ordering::Relaxed);
        if count > 0 {
            out.push_str(&format!("{nr} {} {count}\n", syscall_name(nr)));
        }
    }
    out
}

/// Reset missing-syscall counters (used by unit tests).
#[cfg(test)]
pub fn reset_missing_syscalls() {
    for nr in 0..MAX_SYSCALL_NR {
        MISSING_COUNTS[nr].store(0, Ordering::Relaxed);
        MISSING_LOGGED[nr].store(false, Ordering::Relaxed);
    }
}

/// Format a single `strace`-style line for `/proc/<pid>/lobster_trace`.
#[must_use]
pub fn format_trace_line(
    pid: u64,
    name: &str,
    args: [u64; 6],
    kinds: [ArgKind; 6],
    res: Result<u64, Errno>,
) -> String {
    let mut line = format!("[pid {pid}] {name}(");
    let mut first = true;
    for idx in 0..6 {
        if kinds[idx] == ArgKind::None {
            break;
        }
        if !first {
            line.push_str(", ");
        }
        first = false;
        push_arg(&mut line, args[idx], kinds[idx]);
    }
    match res {
        Ok(val) => line.push_str(&format!(") = {val}")),
        Err(err) => line.push_str(&format!(") = -{} (errno)", err.code())),
    }
    line
}

fn push_arg(out: &mut String, val: u64, kind: ArgKind) {
    match kind {
        ArgKind::None => {}
        ArgKind::Fd | ArgKind::Int => out.push_str(&format!("{}", val as i64)),
        ArgKind::UInt => out.push_str(&format!("{val}")),
        ArgKind::Hex | ArgKind::Ptr | ArgKind::Flags | ArgKind::Path => {
            out.push_str(&format!("{val:#x}"));
        }
    }
}

/// Dispatch a syscall through `table`, returning `-ENOSYS` for empty slots.
pub fn dispatch_from_table(
    table: &[Option<SyscallEntry>; MAX_SYSCALL_NR],
    ctx: &mut SyscallCtx,
    nr: usize,
    args: [u64; 6],
) -> Result<u64, Errno> {
    if nr >= MAX_SYSCALL_NR {
        return Err(Errno::ENOSYS);
    }
    let Some(entry) = table[nr] else {
        record_missing_syscall(nr, ctx.comm_str());
        return Err(Errno::ENOSYS);
    };
    let res = (entry.handler)(ctx, args);
    if matches!(res, Err(Errno::ENOSYS)) {
        record_missing_syscall(nr, ctx.comm_str());
    }
    res
}
