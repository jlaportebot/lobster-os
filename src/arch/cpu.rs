//! CPU-level utilities: EL checking, system register access, barriers
//!
//! This module contains ARM64-specific implementations. For other targets,
//! stub implementations are provided.

/// Core number from a raw `MPIDR_EL1`. The Pi 5 counts its cores in Aff1,
/// QEMU's compatible machine in Aff0; the other field is zero on both. boot.S
/// (`CORE_ID`) applies the same rule.
#[must_use]
pub const fn core_id_of(mpidr: u64) -> u64 {
    ((mpidr >> 8) | mpidr) & 0xFF
}

#[cfg(target_arch = "aarch64")]
mod arm64 {
    /// Read the current Exception Level (0-3)
    #[inline]
    pub fn current_el() -> u32 {
        let el: u64;
        unsafe { core::arch::asm!("mrs {}, CurrentEL", out(reg) el) }
        ((el >> 2) & 0b11) as u32
    }

    /// Read the stack pointer
    #[inline]
    pub fn read_sp() -> u64 {
        let sp: u64;
        unsafe { core::arch::asm!("mov {}, sp", out(reg) sp) }
        sp
    }

    /// Number of the core this runs on.
    #[inline]
    pub fn core_id() -> u64 {
        let mpidr: u64;
        // SAFETY: MPIDR_EL1 is a read-only identification register.
        unsafe { core::arch::asm!("mrs {}, MPIDR_EL1", out(reg) mpidr) }
        super::core_id_of(mpidr)
    }

    /// Enable IRQs (unmask in DAIF)
    #[inline]
    pub fn enable_irqs() {
        // Host tests run in user space, where DAIF is not accessible.
        #[cfg(not(all(test, feature = "std")))]
        unsafe {
            core::arch::asm!("msr DAIFClr, #2")
        }
    }

    /// Disable IRQs (mask in DAIF)
    #[inline]
    pub fn disable_irqs() {
        // Host tests run in user space, where DAIF is not accessible.
        #[cfg(not(all(test, feature = "std")))]
        unsafe {
            core::arch::asm!("msr DAIFSet, #2")
        }
    }

    /// Mask IRQs and return the previous DAIF, for [`irq_restore`].
    #[inline]
    pub fn irq_save() -> u64 {
        let daif = read_daif();
        disable_irqs();
        daif
    }

    /// Put DAIF back to a value returned by [`irq_save`].
    #[inline]
    pub fn irq_restore(daif: u64) {
        // Host tests run in user space, where DAIF is not accessible.
        #[cfg(not(all(test, feature = "std")))]
        // SAFETY: writes back a mask state this core was already running with.
        unsafe {
            core::arch::asm!("msr DAIF, {}", in(reg) daif)
        }
        #[cfg(all(test, feature = "std"))]
        let _ = daif;
    }

    /// The exception mask bits; reads as "all masked" in host tests.
    #[inline]
    pub fn read_daif() -> u64 {
        #[cfg(not(all(test, feature = "std")))]
        {
            let daif: u64;
            // SAFETY: reading DAIF has no side effects at EL1.
            unsafe { core::arch::asm!("mrs {}, DAIF", out(reg) daif) }
            daif
        }
        #[cfg(all(test, feature = "std"))]
        super::DAIF_IRQ_MASK
    }

    /// Enable FIQs
    #[inline]
    #[allow(dead_code)]
    pub fn enable_fiqs() {
        unsafe { core::arch::asm!("msr DAIFClr, #4") }
    }

    /// Wait For Event (low-power idle)
    #[inline]
    pub fn wfe() {
        unsafe { core::arch::asm!("wfe") }
    }

    /// Wait For Interrupt — on QEMU TCG this traps to the host and
    /// yields the vCPU to the emulator main loop, letting monitor
    /// commands (screendump, HMP) run while the guest "busy-waits".
    #[inline]
    pub fn wfi() {
        unsafe { core::arch::asm!("wfi") }
    }

    /// Send Event (wake other cores)
    #[inline]
    #[allow(dead_code)]
    pub fn sev() {
        unsafe { core::arch::asm!("sev") }
    }

    /// Data Synchronization Barrier
    #[inline]
    pub fn dsb() {
        unsafe { core::arch::asm!("dsb sy") }
    }

    /// Instruction Synchronization Barrier
    #[inline]
    pub fn isb() {
        unsafe { core::arch::asm!("isb") }
    }

    /// No-op
    #[inline]
    pub fn nop() {
        unsafe { core::arch::asm!("nop") }
    }

    /// Relax/yield for busy-wait loops (same as nop for ARM64)
    #[inline]
    pub fn relax() {
        nop();
    }

    /// Delay for approximately `us` microseconds using a busy-wait loop.
    /// Calibrated for ~1 GHz CPU: each iteration ≈ 10 ns (3–4 instructions).
    #[inline]
    pub fn delay_us(us: u64) {
        let iterations = us * 100; // 100 iterations per µs at ~1 GHz
        for _ in 0..iterations {
            nop();
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub use arm64::*;

/// The IRQ mask bit (I) as `mrs x, DAIF` reports it.
const DAIF_IRQ_MASK: u64 = 1 << 7;

/// True when a DAIF value has IRQs masked.
pub const fn daif_masks_irqs(daif: u64) -> bool {
    daif & DAIF_IRQ_MASK != 0
}

#[cfg(not(target_arch = "aarch64"))]
mod stub {
    /// Read the current Exception Level (0-3) - stub returns 1 (EL1)
    #[inline]
    pub fn current_el() -> u32 {
        1
    }

    /// Read the stack pointer - stub returns 0
    #[inline]
    pub fn read_sp() -> u64 {
        0
    }

    /// Number of this core - stub returns 0
    #[inline]
    pub fn core_id() -> u64 {
        0
    }

    /// Enable IRQs - no-op on non-ARM64
    #[inline]
    pub fn enable_irqs() {}

    /// Disable IRQs - no-op on non-ARM64
    #[inline]
    pub fn disable_irqs() {}

    /// Mask IRQs and save the state - no-op on non-ARM64
    #[inline]
    pub fn irq_save() -> u64 {
        0
    }

    /// Restore the IRQ state - no-op on non-ARM64
    #[inline]
    pub fn irq_restore(_daif: u64) {}

    /// Exception mask bits - reads as "all masked" on non-ARM64
    #[inline]
    pub fn read_daif() -> u64 {
        super::DAIF_IRQ_MASK
    }

    /// Enable FIQs - no-op on non-ARM64
    #[inline]
    #[allow(dead_code)]
    pub fn enable_fiqs() {}

    /// Wait For Event - no-op on non-ARM64
    #[inline]
    pub fn wfe() {}

    /// Send Event - no-op on non-ARM64
    #[inline]
    #[allow(dead_code)]
    pub fn sev() {}

    /// Data Synchronization Barrier - no-op on non-ARM64
    #[inline]
    pub fn dsb() {}

    /// Instruction Synchronization Barrier - no-op on non-ARM64
    #[inline]
    pub fn isb() {}

    /// No-op
    #[inline]
    pub fn nop() {}

    /// Relax/yield for busy-wait loops - no-op on non-ARM64
    #[inline]
    pub fn relax() {}

    /// Delay for approximately `us` microseconds - stub does nothing
    #[inline]
    pub fn delay_us(_us: u64) {}
}

#[cfg(not(target_arch = "aarch64"))]
pub use stub::*;

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::{core_id_of, daif_masks_irqs};

    #[test]
    fn the_core_number_comes_from_whichever_affinity_field_counts() {
        assert_eq!(core_id_of(0x8000_0000), 0);
        assert_eq!(core_id_of(0x8100_0300), 3);
        assert_eq!(core_id_of(0x8000_0002), 2);
    }

    #[test]
    fn only_the_i_bit_counts_as_irqs_masked() {
        assert!(daif_masks_irqs(0x3C0));
        assert!(daif_masks_irqs(0x80));
        assert!(!daif_masks_irqs(0x340));
        assert!(!daif_masks_irqs(0));
    }
}
