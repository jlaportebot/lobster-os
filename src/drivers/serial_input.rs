//! Interrupt-driven serial input from UART10
//!
//! Provides:
//! - Ring buffer for received characters
//! - UART10 RX interrupt enable (SPI 121)
//! - Non-blocking read interface for the shell
//! - Line editing: backspace, echo, line buffering

use crate::cmdline::{LineError, SerialLine, MAX_CMD_LEN};
use crate::drivers::uart::Uart10;

/// UART10 GIC SPI number
pub const UART10_SPI: u32 = 121;

/// Ring buffer size (must be power of 2)
const RX_BUF_SIZE: usize = 512;

/// RX ring buffer — stores raw bytes from UART
static mut RX_RING: [u8; RX_BUF_SIZE] = [0; RX_BUF_SIZE];
static mut RX_HEAD: usize = 0; // Where to write next (ISR side)
static mut RX_TAIL: usize = 0; // Where to read next (consumer side)

/// Line buffer — completed lines ready for shell
static mut LINE_BUF: [u8; MAX_CMD_LEN] = [0; MAX_CMD_LEN];
static mut LINE_LEN: usize = 0;

/// Number of complete lines available
static mut LINE_COUNT: usize = 0;

/// Current input line being assembled
static mut INPUT: SerialLine = SerialLine::new();

/// Echo flag — when true, received chars are echoed back
static mut ECHO_ENABLED: bool = true;

/// Initialize serial input: enable UART10 RX interrupt
#[cfg(target_arch = "aarch64")]
pub unsafe fn init() {
    // Clear ring buffer state
    RX_HEAD = 0;
    RX_TAIL = 0;
    LINE_COUNT = 0;
    LINE_LEN = 0;
    input().clear();
    ECHO_ENABLED = true;

    // UART base address — QEMU uses 0x7D00_1000, real Pi 5 uses 0x10_7D00_1000
    #[cfg(all(feature = "qemu", not(feature = "qemu_raspi5b")))]
    const UART10_BASE: u64 = 0x7D00_1000;
    #[cfg(feature = "qemu_raspi5b")]
    const UART10_BASE: u64 = 0x7D00_1000;
    #[cfg(not(feature = "qemu_raspi5b"))]
    const UART10_BASE: u64 = 0x10_7D00_1000;

    const UART_IMSC: u64 = UART10_BASE + 0x038;
    const UART_ICR: u64 = UART10_BASE + 0x044;
    // Enable RX interrupt + RX timeout interrupt
    core::ptr::write_volatile(UART_IMSC as *mut u32, (1 << 4) | (1 << 6));
    // Clear any pending UART interrupts
    core::ptr::write_volatile(UART_ICR as *mut u32, 0x7FF);

    // Enable UART10 SPI in GIC — real hardware only.
    // QEMU raspi5b: taking the RX IRQ vectors into a PSTATE.IL-class UNDEF
    // at the IRQ handler entry (all instructions UNDEF, even nops — verified
    // via direct image patching). Polled input (shell::poll) is used there;
    // it is faster than IRQ-per-byte for the emulated serial anyway.
    #[cfg(not(feature = "qemu_raspi5b"))]
    {
        crate::arch::gic::Gic::enable_spi(UART10_SPI);
        crate::arch::gic::Gic::set_config(UART10_SPI, 0b10); // Edge-triggered
        crate::arch::gic::Gic::set_priority(UART10_SPI, 0x60); // Higher priority than timer
    }

    crate::println!("[serial] UART10 RX interrupt enabled (SPI {})", UART10_SPI);
}

#[cfg(target_arch = "x86_64")]
pub unsafe fn init() {}

/// Called from IRQ handler when UART10 interrupt fires
#[cfg(target_arch = "aarch64")]
pub unsafe fn handle_irq() {
    #[cfg(all(feature = "qemu", not(feature = "qemu_raspi5b")))]
    const UART10_BASE: u64 = 0x7D00_1000;
    #[cfg(feature = "qemu_raspi5b")]
    const UART10_BASE: u64 = 0x7D00_1000;
    #[cfg(not(feature = "qemu_raspi5b"))]
    const UART10_BASE: u64 = 0x10_7D00_1000;
    const UART_DR: u64 = UART10_BASE + 0x000;
    const UART_FR: u64 = UART10_BASE + 0x018;
    const UART_RIS: u64 = UART10_BASE + 0x03C;
    const UART_ICR: u64 = UART10_BASE + 0x044;

    // Read masked interrupt status
    let ris = core::ptr::read_volatile(UART_RIS as *const u32);
    let rx_pending = (ris & (1 << 4)) != 0; // RX interrupt
    let rt_pending = (ris & (1 << 6)) != 0; // RX timeout

    if !rx_pending && !rt_pending {
        return;
    }

    // Drain all available bytes from RX FIFO
    while (core::ptr::read_volatile(UART_FR as *const u32) & (1 << 4)) == 0 {
        let byte = core::ptr::read_volatile(UART_DR as *const u32) as u8;

        // A dropped byte would shorten a command, so a full ring is emptied
        // into the line editor first.
        if (RX_HEAD + 1) & (RX_BUF_SIZE - 1) == RX_TAIL {
            process_rx_bytes();
        }
        let next_head = (RX_HEAD + 1) & (RX_BUF_SIZE - 1);
        RX_RING[RX_HEAD] = byte;
        RX_HEAD = next_head;
    }

    // Clear UART interrupts
    core::ptr::write_volatile(UART_ICR as *mut u32, (1 << 4) | (1 << 6));

    // Move IRQ-captured bytes through the line editor so the shell sees
    // them. Without this, bytes received while user code runs at EL0
    // (IRQs unmasked) sat in the ring forever and commands went missing.
    process_rx_bytes();
}

#[cfg(target_arch = "x86_64")]
pub unsafe fn handle_irq() {}

/// Process a single byte directly (no ring buffer). Used for cooperative polling.
#[cfg(target_arch = "aarch64")]
pub unsafe fn feed_byte(byte: u8) {
    process_byte(byte);
}

#[cfg(target_arch = "x86_64")]
pub unsafe fn feed_byte(_byte: u8) {}

/// Process bytes from the ring buffer into line buffer
unsafe fn process_rx_bytes() {
    while RX_TAIL != RX_HEAD {
        let byte = RX_RING[RX_TAIL];
        RX_TAIL = (RX_TAIL + 1) & (RX_BUF_SIZE - 1);

        process_byte(byte);
    }
}

/// The line being typed on the console.
///
/// # Safety
/// The caller is the only user of the line editor: the UART handler or the
/// cooperative poll, never both at once.
unsafe fn input() -> &'static mut SerialLine {
    // SAFETY: exclusive by this function's contract.
    unsafe { &mut *core::ptr::addr_of_mut!(INPUT) }
}

/// Take `count` characters off the screen, if the console echoes.
unsafe fn erase_echoed(count: usize) {
    if !ECHO_ENABLED {
        return;
    }
    for _ in 0..count {
        Uart10::puts("\x08 \x08");
    }
}

/// Add a byte to the line, echoing it only if it was kept.
unsafe fn type_byte(byte: u8) {
    if input().push(byte) && ECHO_ENABLED {
        Uart10::putc(byte);
    }
}

/// Hand the finished line to the shell, or say why it was refused.
unsafe fn submit_line() {
    if ECHO_ENABLED {
        Uart10::puts("\r\n");
    }
    let line = match input().finish() {
        Ok(line) => line,
        Err(err) => {
            refuse(err);
            &[]
        }
    };
    // An empty line is still a line: the shell must reprint its prompt so the
    // user (and the test harness) sees that the command finished.
    if LINE_COUNT == 0 {
        LINE_BUF[..line.len()].copy_from_slice(line);
        LINE_LEN = line.len();
        LINE_COUNT = 1;
    }
}

/// Tell the console user that a line will not run.
fn refuse(err: LineError) {
    Uart10::puts(&alloc::format!("{err}\r\n"));
}

/// Process a single byte through the line editor
unsafe fn process_byte(byte: u8) {
    match byte {
        // Backspace / Delete
        0x7F | 0x08 => {
            if input().backspace() {
                erase_echoed(1);
            }
        }
        b'\r' | b'\n' => submit_line(),
        // Ctrl+C — cancel current input
        0x03 => {
            if ECHO_ENABLED {
                Uart10::puts("^C\r\n");
            }
            input().clear();
            // SIGINT for the foreground `run` job; delivered by the main loop.
            crate::shell::foreground::request_interrupt();
        }
        // Ctrl+U — kill entire line
        0x15 => erase_echoed(input().clear()),
        // Printable ASCII
        0x20..=0x7E => type_byte(byte),
        // A tab separates words, so it must not vanish from the line.
        b'\t' => type_byte(b' '),
        0x80..=0xFF => input().reject(),
        _ => {}
    }
}

/// Check if a complete line is available (non-blocking)
pub fn has_line() -> bool {
    unsafe { LINE_COUNT > 0 }
}

/// Read a complete line into the provided buffer.
/// Returns the number of bytes copied, or 0 if no line available.
/// This is non-blocking.
pub fn read_line(buf: &mut [u8]) -> usize {
    unsafe {
        if LINE_COUNT == 0 {
            return 0;
        }

        let len = LINE_LEN.min(buf.len());
        buf[..len].copy_from_slice(&LINE_BUF[..len]);

        // Reset line buffer
        LINE_LEN = 0;
        LINE_COUNT = 0;

        len
    }
}

/// Poll for a single byte (non-blocking, no line editing).
/// Returns Some(byte) if available, None otherwise.
pub fn poll_byte() -> Option<u8> {
    unsafe {
        if RX_HEAD != RX_TAIL {
            let byte = RX_RING[RX_TAIL];
            RX_TAIL = (RX_TAIL + 1) & (RX_BUF_SIZE - 1);
            Some(byte)
        } else {
            None
        }
    }
}

/// Blocking read of a single byte (spins until available)
pub fn read_byte() -> u8 {
    loop {
        if let Some(b) = poll_byte() {
            return b;
        }
        crate::arch::cpu::wfe();
    }
}

/// Blocking read of a full line (waits for Enter key).
/// Echoes characters if echo is enabled. Processes backspace.
/// Returns the line length (excluding the newline).
pub fn read_line_blocking(buf: &mut [u8]) -> usize {
    let mut len = 0;
    let mut excess = 0;
    loop {
        // Poll UART directly (same path as shell::poll uses)
        // This is necessary because poll() consumes bytes via feed_byte()
        // which fills LINE_BUF, not RX_RING.
        if crate::drivers::uart::Uart10::has_data() {
            while let Some(b) = crate::drivers::uart::Uart10::read_byte_nb() {
                match b {
                    b'\r' | b'\n' => {
                        Uart10::puts("\r\n");
                        if excess == 0 {
                            return len;
                        }
                        // Cut input must not be used: ask for the line again.
                        Uart10::puts(&alloc::format!(
                            "line too long ({} bytes, limit {})\r\n",
                            len + excess,
                            buf.len()
                        ));
                        (len, excess) = (0, 0);
                    }
                    0x08 | 0x7F => {
                        // Backspace or Delete
                        if excess > 0 {
                            excess -= 1;
                        } else if len > 0 {
                            len -= 1;
                            if unsafe { ECHO_ENABLED } {
                                Uart10::puts("\x08 \x08");
                            }
                        }
                    }
                    _ => {
                        if len < buf.len() {
                            buf[len] = b;
                            len += 1;
                            if unsafe { ECHO_ENABLED } {
                                Uart10::putc(b);
                            }
                        } else {
                            excess += 1;
                        }
                    }
                }
            }
        }
        // Wait for more input
        crate::arch::cpu::wfe();
    }
}

/// Set echo mode
pub fn set_echo(enabled: bool) {
    unsafe { ECHO_ENABLED = enabled };
}

/// Get current echo mode
pub fn echo_enabled() -> bool {
    unsafe { ECHO_ENABLED }
}

/// Get the number of bytes in the RX ring buffer
pub fn rx_available() -> usize {
    unsafe {
        if RX_HEAD >= RX_TAIL {
            RX_HEAD - RX_TAIL
        } else {
            RX_BUF_SIZE - RX_TAIL + RX_HEAD
        }
    }
}

// x86_64 stub implementations
#[cfg(target_arch = "x86_64")]
mod x86_64_stubs {
    use super::*;

    pub unsafe fn init() {}

    pub fn has_line() -> bool {
        false
    }

    pub fn read_line(_buf: &mut [u8]) -> usize {
        0
    }

    pub fn poll_byte() -> Option<u8> {
        None
    }

    pub fn read_byte() -> u8 {
        0
    }

    pub fn read_line_blocking(_buf: &mut [u8]) -> usize {
        0
    }

    pub fn set_echo(_enabled: bool) {}

    pub fn echo_enabled() -> bool {
        false
    }

    pub fn rx_available() -> usize {
        0
    }
}

#[cfg(target_arch = "x86_64")]
pub use x86_64_stubs::*;
