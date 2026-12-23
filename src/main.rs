//! LobsterOS — Bare-metal Rust OS for Raspberry Pi 5 (BCM2712)
//!
//! Binary entry point that delegates to the library.

#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(not(feature = "std"), no_main)]
#![allow(
    dead_code,
    static_mut_refs,
    clippy::manual_div_ceil,
    clippy::missing_safety_doc,
    clippy::needless_range_loop,
    clippy::unnecessary_cast
)]

extern crate alloc;

use core::arch::global_asm;
use lobster_os::kernel_main;

#[cfg(target_arch = "aarch64")]
global_asm!(include_str!("boot.S"));

// Linker symbols for kernel boundaries
extern "C" {
    static __kernel_end: u64;
    static __bss_start: u64;
    static __bss_end: u64;
}

/// Kernel entry point for AArch64 — called from boot.S with x0 = DTB pointer.
/// Not built for host `std` test binaries (their C runtime owns _start).
#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
#[no_mangle]
pub extern "C" fn _start(dtb_ptr: *const u8) -> ! {
    kernel_main(dtb_ptr)
}

/// Kernel initialization — called from boot.S with x0 = DTB pointer
#[cfg(target_arch = "aarch64")]
#[no_mangle]
pub unsafe extern "C" fn kernel_init(dtb_ptr: u64) -> ! {
    // Delegate to library's kernel_main
    lobster_os::kernel_main(dtb_ptr as *const u8)
}

/// Secondary core initialization — called from boot.S for cores 1-3
#[cfg(target_arch = "aarch64")]
#[no_mangle]
pub unsafe extern "C" fn secondary_core_init(_core_id: u64) -> ! {
    // For now, just halt
    loop {
        core::arch::asm!("wfe");
    }
}
