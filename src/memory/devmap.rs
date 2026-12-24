//! Physical addresses of every device, and the one way to reach them.
//!
//! Drivers name a device by its physical constant here and turn it into a
//! pointer value with [`mmio`]. No driver adds a mapping offset itself.

use super::kmap::PhysRange;
use super::DEVICE_MAP_START;

/// Start of the BCM2712 SoC peripheral range (above 4 GiB).
pub const SOC_PHYS_BASE: u64 = 0x10_0000_0000;
/// Bytes of the SoC range that are mapped.
pub const SOC_PHYS_SIZE: u64 = 0x1_0000_0000;

/// GIC-400 distributor.
#[cfg(not(all(feature = "qemu", not(feature = "qemu_raspi5b"))))]
pub const GICD_PHYS: u64 = 0x10_7FFF_9000;
/// GIC-400 distributor (QEMU raspi4b).
#[cfg(all(feature = "qemu", not(feature = "qemu_raspi5b")))]
pub const GICD_PHYS: u64 = 0xFF84_1000;
/// GIC-400 CPU interface.
#[cfg(not(all(feature = "qemu", not(feature = "qemu_raspi5b"))))]
pub const GICC_PHYS: u64 = 0x10_7FFF_A000;
/// GIC-400 CPU interface (QEMU raspi4b).
#[cfg(all(feature = "qemu", not(feature = "qemu_raspi5b")))]
pub const GICC_PHYS: u64 = 0xFF84_2000;

/// PL011 console UART.
#[cfg(not(feature = "qemu"))]
pub const UART_PHYS: u64 = 0x10_7D00_1000;
/// PL011 console UART (QEMU raspi4b).
#[cfg(all(feature = "qemu", not(feature = "qemu_raspi5b")))]
pub const UART_PHYS: u64 = 0xFE_201_000;
/// PL011 console UART (QEMU raspi5b).
#[cfg(feature = "qemu_raspi5b")]
pub const UART_PHYS: u64 = 0x7D00_1000;

/// PL011 registers as the RX interrupt path addresses them.
#[cfg(not(feature = "qemu_raspi5b"))]
pub const UART_RX_PHYS: u64 = 0x10_7D00_1000;
/// PL011 registers as the RX interrupt path addresses them (QEMU raspi5b).
#[cfg(feature = "qemu_raspi5b")]
pub const UART_RX_PHYS: u64 = UART_PHYS;

/// BCM system timer (1 MHz).
#[cfg(not(feature = "qemu"))]
pub const SYSTEM_TIMER_PHYS: u64 = 0x10_7C00_3000;
/// BCM system timer (QEMU raspi4b).
#[cfg(all(feature = "qemu", not(feature = "qemu_raspi5b")))]
pub const SYSTEM_TIMER_PHYS: u64 = 0xFE00_3000;
/// BCM system timer (QEMU raspi5b).
#[cfg(feature = "qemu_raspi5b")]
pub const SYSTEM_TIMER_PHYS: u64 = 0x7C00_3000;

/// VideoCore property mailbox.
#[cfg(not(feature = "qemu"))]
pub const MAILBOX_PHYS: u64 = 0x10_7C00_B880;
/// VideoCore property mailbox (QEMU raspi4b).
#[cfg(all(feature = "qemu", not(feature = "qemu_raspi5b")))]
pub const MAILBOX_PHYS: u64 = 0xFE_00_B880;
/// VideoCore property mailbox (QEMU raspi5b).
#[cfg(feature = "qemu_raspi5b")]
pub const MAILBOX_PHYS: u64 = 0x7C00_B880;

/// xHCI USB host controller.
#[cfg(not(feature = "qemu_raspi5b"))]
pub const XHCI_PHYS: u64 = 0x0001_00C5_0000;
/// xHCI USB host controller (QEMU raspi5b).
#[cfg(feature = "qemu_raspi5b")]
pub const XHCI_PHYS: u64 = 0x7C20_0000;

/// EMMC2 SD host controller.
pub const EMMC2_PHYS: u64 = 0x10_00C0_0000;
/// SDIO2 host controller (WiFi).
pub const SDIO2_PHYS: u64 = 0x10_0110_0000;
/// GENET Ethernet MAC.
pub const GENET_PHYS: u64 = 0x10_7D50_0000;
/// BCM2712 GPIO controller.
pub const GPIO_PHYS: u64 = 0x10_7D50_4000;
/// PWM audio block.
pub const PWM_PHYS: u64 = 0x10_7C00_C000;
/// Clock manager.
pub const CLOCK_PHYS: u64 = 0x10_7C10_1000;
/// GPIO block used for the PWM audio pins.
pub const AUDIO_GPIO_PHYS: u64 = 0x10_7C20_0000;
/// Power management / watchdog block.
pub const PM_PHYS: u64 = 0x10_7C10_0000;
/// Timer read by the panic reboot delay.
pub const PANIC_TIMER_PHYS: u64 = 0x10_3000_0000;
/// Watchdog written by the panic reboot fallback.
pub const PANIC_WATCHDOG_PHYS: u64 = SOC_PHYS_BASE;

/// LobsterOS paravirtual input device (QEMU raspi5b).
pub const LOBSTER_INPUT_PHYS: u64 = 0x7D00_8000;
/// LobsterOS paravirtual network proxy.
pub const LOBSTER_NET_PHYS: u64 = 0x7D00_9000;
/// LobsterOS paravirtual fast serial port.
pub const LOBSTER_SERIAL_PHYS: u64 = 0x7D10_0000;
/// LobsterOS paravirtual block device.
pub const LOBSTER_DISK_PHYS: u64 = 0x7D20_0000;
/// LobsterOS paravirtual host share.
pub const LOBSTER_SHARE_PHYS: u64 = 0x7D30_0000;
/// LobsterOS paravirtual audio sink.
pub const LOBSTER_AUDIO_PHYS: u64 = 0x7D40_0000;
/// LobsterOS paravirtual host settings.
pub const LOBSTER_SYS_PHYS: u64 = 0x7D50_0000;

/// Address the kernel uses for the device register at physical address `pa`.
#[must_use]
pub const fn mmio(pa: u64) -> u64 {
    DEVICE_MAP_START + pa
}

/// The whole SoC peripheral range.
const SOC_WINDOW: PhysRange = PhysRange {
    start: SOC_PHYS_BASE,
    end: SOC_PHYS_BASE + SOC_PHYS_SIZE,
};

/// QEMU raspi5b VideoCore RAM, which holds the framebuffer.
pub const VC_RAM_PHYS: u64 = 0x3C00_0000;
/// Size of the VideoCore RAM.
pub const VC_RAM_SIZE: u64 = 0x0400_0000;

/// Physical ranges (2 MiB aligned) mapped in the device window.
#[cfg(feature = "qemu_raspi5b")]
pub const WINDOWS: &[PhysRange] = &[
    PhysRange {
        start: VC_RAM_PHYS,
        end: VC_RAM_PHYS + VC_RAM_SIZE,
    },
    PhysRange {
        start: 0x7C00_0000,
        end: 0x7E00_0000,
    },
    SOC_WINDOW,
];
/// Physical ranges mapped in the device window (QEMU raspi4b).
#[cfg(all(feature = "qemu", not(feature = "qemu_raspi5b")))]
pub const WINDOWS: &[PhysRange] = &[
    PhysRange {
        start: 0xFC00_0000,
        end: 0x1_0000_0000,
    },
    SOC_WINDOW,
];
/// Physical ranges mapped in the device window (Pi 5: SoC and USB).
#[cfg(not(feature = "qemu"))]
pub const WINDOWS: &[PhysRange] = &[
    PhysRange {
        start: 0x1_00C0_0000,
        end: 0x1_00E0_0000,
    },
    SOC_WINDOW,
];
