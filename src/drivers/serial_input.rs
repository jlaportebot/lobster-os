//! Interrupt-driven serial input from UART10
//!
//! Provides:
//! - Ring buffer for received characters
//! - UART10 RX interrupt enable (SPI 121)
//! - Non-blocking read interface for the shell
//! - Line editing: backspace, echo, line buffering

use crate::cmdline::{LineError, LineQueue, SerialLine};
use crate::drivers::uart::Uart10;
use core::sync::atomic::{AtomicBool, Ordering};

/// UART10 GIC SPI number
pub const UART10_SPI: u32 = 121;

/// Completed lines waiting for the shell.
static mut LINES: LineQueue = LineQueue::new();

/// Whether the last byte was a carriage return, so that the line feed of a
/// CR LF pair is not taken as a second, empty line.
static AFTER_CR: AtomicBool = AtomicBool::new(false);

/// Current input line being assembled
static mut INPUT: SerialLine = SerialLine::new();

/// Echo flag — when true, received chars are echoed back
static mut ECHO_ENABLED: bool = true;

/// Initialize serial input: enable UART10 RX interrupt
#[cfg(target_arch = "aarch64")]
pub unsafe fn init() {
    // Clear ring buffer state
    *lines() = LineQueue::new();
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

    // Clear UART interrupts
    core::ptr::write_volatile(UART_ICR as *mut u32, (1 << 4) | (1 << 6));

    // Take bytes while lines have somewhere to go; the rest stay in the FIFO
    // for the main loop's poll.
    take_input_while_room(|| {
        let empty = (core::ptr::read_volatile(UART_FR as *const u32) & (1 << 4)) != 0;
        (!empty).then(|| core::ptr::read_volatile(UART_DR as *const u32) as u8)
    });
}

#[cfg(target_arch = "x86_64")]
pub unsafe fn handle_irq() {}

/// Feed console bytes to the line editor until a line is complete. The rest
/// stay unread until that line has run.
#[cfg(target_arch = "aarch64")]
pub fn take_input(next: impl FnMut() -> Option<u8>) {
    feed_until(next, has_line);
}

/// Feed console bytes while a completed line still has somewhere to go.
#[cfg(target_arch = "aarch64")]
fn take_input_while_room(next: impl FnMut() -> Option<u8>) {
    // SAFETY: reading the queue's fill level from the only producer.
    feed_until(next, || unsafe { lines().is_full() });
}

#[cfg(target_arch = "aarch64")]
fn feed_until(mut next: impl FnMut() -> Option<u8>, stop: impl Fn() -> bool) {
    while !stop() {
        let Some(byte) = next() else {
            break;
        };
        // SAFETY: each caller is the only user of the line editor at the time.
        unsafe { feed_byte(byte) };
    }
}

/// Process a single byte directly (no ring buffer). Used for cooperative polling.
#[cfg(target_arch = "aarch64")]
pub unsafe fn feed_byte(byte: u8) {
    process_byte(byte);
}

#[cfg(target_arch = "x86_64")]
pub unsafe fn feed_byte(_byte: u8) {}

/// The queue of completed lines.
///
/// # Safety
/// As for [`input`]; [`read_line`] also masks IRQs around its use.
unsafe fn lines() -> &'static mut LineQueue {
    // SAFETY: exclusive by this function's contract.
    unsafe { &mut *core::ptr::addr_of_mut!(LINES) }
}

/// Whether `byte` is the line feed of a CR LF pair, to be ignored.
pub fn is_crlf_tail(byte: u8) -> bool {
    AFTER_CR.swap(byte == b'\r', Ordering::Relaxed) && byte == b'\n'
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
    // user (and the test harness) sees that the command finished. Every
    // feeder stops before the queue fills, so the push cannot fail.
    if !lines().push(line) {
        Uart10::puts("input queue full; line not run\r\n");
    }
}

/// Tell the console user that a line will not run.
fn refuse(err: LineError) {
    Uart10::puts(&alloc::format!("{err}\r\n"));
}

/// Process a single byte through the line editor
unsafe fn process_byte(byte: u8) {
    if is_crlf_tail(byte) {
        return;
    }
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
    // SAFETY: reads the fill level only.
    unsafe { !lines().is_empty() }
}

/// Copy the oldest completed line into `buf`; 0 if there is none.
pub fn read_line(buf: &mut [u8]) -> usize {
    let daif = crate::arch::cpu::irq_save();
    // SAFETY: IRQs are masked, so the UART handler cannot run meanwhile.
    let len = unsafe { lines().pop(buf) };
    crate::arch::cpu::irq_restore(daif);
    len.unwrap_or(0)
}

/// Blocking read of a full line (waits for Enter key).
/// Echoes characters if echo is enabled. Processes backspace.
/// Returns the line length (excluding the newline).
pub fn read_line_blocking(buf: &mut [u8]) -> usize {
    let mut len = 0;
    let mut excess = 0;
    loop {
        // Poll UART directly (same path as shell::poll uses)
        // The line editor is bypassed: this line answers a prompt.
        if crate::drivers::uart::Uart10::has_data() {
            while let Some(b) = crate::drivers::uart::Uart10::read_byte_nb() {
                if is_crlf_tail(b) {
                    continue;
                }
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

#[cfg(target_arch = "x86_64")]
mod x86_64_stubs {
    use super::*;

    pub unsafe fn init() {}

    pub fn has_line() -> bool {
        false
    }

    pub fn take_input(_next: impl FnMut() -> Option<u8>) {}

    pub fn read_line(_buf: &mut [u8]) -> usize {
        0
    }

    pub fn read_line_blocking(_buf: &mut [u8]) -> usize {
        0
    }

    pub fn set_echo(_enabled: bool) {}

    pub fn echo_enabled() -> bool {
        false
    }
}

#[cfg(target_arch = "x86_64")]
pub use x86_64_stubs::*;

#[cfg(all(test, feature = "std", target_arch = "aarch64"))]
mod tests {
    use super::*;
    use crate::cmdline::MAX_CMD_LEN;
    use alloc::string::String;
    use alloc::vec::Vec;

    /// Every line the shell gets from `wire`, taking input with `take`.
    fn run_all(wire: &[u8], take: impl Fn(&mut dyn FnMut() -> Option<u8>)) -> Vec<String> {
        let _guard = crate::test_support::serial_guard();
        set_echo(false);
        let mut wire = wire.iter().copied();
        let mut ran = Vec::new();
        let mut buf = [0; MAX_CMD_LEN];
        loop {
            take(&mut || wire.next());
            if !has_line() {
                break;
            }
            let len = read_line(&mut buf);
            ran.push(String::from_utf8_lossy(&buf[..len]).into_owned());
        }
        set_echo(true);
        ran
    }

    #[test]
    fn lines_arriving_together_all_run_in_order() {
        let ran = run_all(b"\nuptime\nfree\r\nps\n", |next| take_input(next));
        assert_eq!(ran, ["", "uptime", "free", "ps"]);
    }

    #[test]
    fn the_interrupt_path_queues_lines_and_drops_none() {
        let ran = run_all(b"a\nb\nc\nd\ne\nf\ng\n", |next| take_input_while_room(next));
        assert_eq!(ran, ["a", "b", "c", "d", "e", "f", "g"]);
    }
}
