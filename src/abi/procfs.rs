//! Group 7: Linux-compatible `/proc` and `/sys` text generators.

use alloc::format;
use alloc::string::String;

use super::sys::{UTS_RELEASE, UTS_SYSNAME, UTS_VERSION};
use super::table::format_missing_syscalls;

/// Format `/proc/version`.
#[must_use]
pub fn format_version() -> String {
    format!("{UTS_SYSNAME} version {UTS_RELEASE} (lobster@pi5) {UTS_VERSION}\n")
}

/// Format `/proc/cpuinfo` for Cortex-A76 cores.
#[must_use]
pub fn format_cpuinfo(core_count: usize) -> String {
    let mut out = String::new();
    for cpu in 0..core_count {
        out.push_str(&format!(
            "processor\t: {cpu}\n\
             CPU implementer\t: 0x41\n\
             CPU architecture: 8\n\
             CPU variant\t: 0x4\n\
             CPU part\t: 0xd0b\n\
             Features\t: fp asimd evtstrm aes pmull sha1 sha2 crc32 atomics fphp asimdhp asimdrdm asimddp\n\n"
        ));
    }
    out
}

/// Format `/proc/lobster/missing_syscalls`.
#[must_use]
pub fn format_missing() -> String {
    format_missing_syscalls()
}

/// Format `/proc/filesystems`.
#[must_use]
pub fn format_filesystems() -> &'static str {
    "nodev\ttmpfs\nnodev\tproc\nnodev\tsysfs\nnodev\tdevtmpfs\next2\n"
}
