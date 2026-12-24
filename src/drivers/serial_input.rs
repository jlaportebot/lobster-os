//! Interrupt-driven serial input from UART10
//!
//! Provides:
//! - Ring buffer for received characters
//! - UART10 RX interrupt enable (SPI 121)
//! - Non-blocking read interface for the shell
//! - Line editing: backspace, echo, line buffering

use crate::cmdline::{LineError, LineQueue, SerialLine};
use crate::drivers::uart::Uart10;
use crate::shell::history::{self, Recall};
use crate::sync::spinlock::Spinlock;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// Progress through an escape sequence from an arrow or other special key.
static ESCAPE: AtomicU8 = AtomicU8::new(ESCAPE_NONE);
const ESCAPE_NONE: u8 = 0;
/// ESC has arrived.
const ESCAPE_STARTED: u8 = 1;
/// `ESC [` has arrived; parameters and the final byte follow.
const ESCAPE_CSI: u8 = 2;

/// Where the console keyboard is in the history.
static RECALL: Spinlock<Recall> = Spinlock::new(Recall::new());

/// UART10 GIC SPI number
pub const UART10_SPI: u32 = 121;

/// Completed lines waiting for the shell.
static mut LINES: LineQueue = LineQueue::new();

/// Whether the last byte was a carriage return, so that the line feed of a
/// CR LF pair is not taken as a second, empty line.
static AFTER_CR: AtomicBool = AtomicBool::new(false);

/// The line just typed was refused, so what waits behind it must go too.
static REFUSED: AtomicBool = AtomicBool::new(false);

/// Silence on the console that ends a paste being discarded.
const DRAIN_QUIET_MS: u64 = 50;
/// Longest a discard may take, should the sender never pause.
const DRAIN_LIMIT_MS: u64 = 2000;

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
    const UART_DR: u64 = UART10_BASE;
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
        if REFUSED.swap(false, Ordering::Relaxed) {
            report_ignored(drain(&mut next));
        }
    }
}

/// Read and drop input until the console has been quiet for a while; true if
/// any of it was text, not only line ends.
#[cfg(target_arch = "aarch64")]
fn drain(next: &mut impl FnMut() -> Option<u8>) -> bool {
    use crate::arch::timer::Timer;
    let start = Timer::counter_ms();
    let (mut last, mut had_text) = (start, false);
    let mut at_line_end = true;
    loop {
        let now = Timer::counter_ms();
        // Past the limit, stop only between lines: the rest of a cut line
        // would run as a command.
        let is_over = now - start >= DRAIN_LIMIT_MS && at_line_end;
        if now - last >= DRAIN_QUIET_MS || is_over {
            return had_text;
        }
        if let Some(byte) = next() {
            at_line_end = byte == b'\r' || byte == b'\n';
            had_text |= !at_line_end;
            last = now;
        }
    }
}

#[cfg(target_arch = "aarch64")]
fn report_ignored(had_text: bool) {
    if had_text {
        Uart10::puts(REST_IGNORED);
    }
}

/// Told to the user when input behind a refused line is thrown away.
pub const REST_IGNORED: &str = "the rest of the pasted text was ignored\r\n";

/// Throw away everything waiting behind a command the shell refused: the
/// queued lines, a half-typed one and the unread bytes.
#[cfg(target_arch = "aarch64")]
pub fn discard_waiting_input() {
    let daif = crate::arch::cpu::irq_save();
    // SAFETY: IRQs are masked, so the UART handler cannot run meanwhile.
    let had_queued = unsafe {
        let had_queued = !lines().is_empty();
        *lines() = LineQueue::new();
        input().clear();
        had_queued
    };
    crate::arch::cpu::irq_restore(daif);
    let had_unread = drain(&mut Uart10::read_byte_nb);
    report_ignored(had_queued || had_unread);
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
    REFUSED.store(true, Ordering::Relaxed);
    Uart10::puts(&alloc::format!("{err}\r\n"));
}

/// Process a single byte through the line editor
unsafe fn process_byte(byte: u8) {
    if is_crlf_tail(byte) || take_escape(byte) {
        return;
    }
    if matches!(byte, b'\r' | b'\n' | 0x03) {
        RECALL.lock().reset();
    }
    match byte {
        // Backspace / Delete
        0x7F | 0x08 if input().backspace() => erase_echoed(1),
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

/// Consume `byte` if it belongs to an escape sequence; Up and Down recall.
unsafe fn take_escape(byte: u8) -> bool {
    let state = ESCAPE.load(Ordering::Relaxed);
    let (next, is_taken) = match (state, byte) {
        (_, 0x1B) => (ESCAPE_STARTED, true),
        (ESCAPE_STARTED, b'[') => (ESCAPE_CSI, true),
        (ESCAPE_CSI, 0x20..=0x3F) => (ESCAPE_CSI, true),
        (ESCAPE_CSI, 0x40..=0x7E) => (ESCAPE_NONE, true),
        _ => (ESCAPE_NONE, false),
    };
    ESCAPE.store(next, Ordering::Relaxed);
    if state == ESCAPE_CSI && matches!(byte, b'A' | b'B') {
        recall(byte == b'A');
    }
    is_taken
}

/// Replace the typed line with the one before or after it in the history.
unsafe fn recall(is_older: bool) {
    // Replacing a line that will be refused would forget why, and what is left
    // of it would then run.
    if input().is_refused() {
        return;
    }
    let typed = alloc::string::String::from(input().as_str());
    let Some(line) = history::step(&mut RECALL.lock(), is_older, &typed) else {
        return;
    };
    erase_echoed(input().clear());
    for byte in line.bytes() {
        type_byte(byte);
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
/// Returns the line length (excluding the newline), or `None` without
/// waiting when the command being run came from the Terminal window: its
/// keys arrive through the main loop, which this would stop.
pub fn read_line_blocking(buf: &mut [u8]) -> Option<usize> {
    if crate::shell::foreground::is_gui_executing() {
        Uart10::puts("this command reads only the serial console; run it there\r\n");
        return None;
    }
    let mut line = PromptLine { len: 0, excess: 0 };
    loop {
        // Poll UART directly (same path as shell::poll uses); the line
        // editor is bypassed because this line answers a prompt.
        while let Some(byte) = Uart10::read_byte_nb() {
            if !is_crlf_tail(byte) && line.feed(buf, byte) {
                return Some(line.len);
            }
        }
        // Wait for more input
        crate::arch::cpu::wfe();
    }
}

/// How far the answer to a prompt has got.
struct PromptLine {
    /// Bytes kept in the caller's buffer.
    len: usize,
    /// Bytes that did not fit.
    excess: usize,
}

impl PromptLine {
    /// Take one byte; true when the whole line is in `buf`.
    fn feed(&mut self, buf: &mut [u8], byte: u8) -> bool {
        match byte {
            b'\r' | b'\n' => return self.end(buf.len()),
            // Backspace or Delete
            0x08 | 0x7F if self.excess > 0 => self.excess -= 1,
            0x08 | 0x7F if self.len > 0 => {
                self.len -= 1;
                if echo_enabled() {
                    Uart10::puts("\x08 \x08");
                }
            }
            0x08 | 0x7F => {}
            _ if self.len < buf.len() => {
                buf[self.len] = byte;
                self.len += 1;
                if echo_enabled() {
                    Uart10::putc(byte);
                }
            }
            _ => self.excess += 1,
        }
        false
    }

    /// Enter: cut input must not be used, so ask for that line again.
    fn end(&mut self, limit: usize) -> bool {
        Uart10::puts("\r\n");
        if self.excess == 0 {
            return true;
        }
        let needed = self.len + self.excess;
        Uart10::puts(&alloc::format!(
            "line too long ({needed} bytes, limit {limit})\r\n"
        ));
        (self.len, self.excess) = (0, 0);
        false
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

    pub fn discard_waiting_input() {}

    pub fn read_line(_buf: &mut [u8]) -> usize {
        0
    }

    pub fn read_line_blocking(_buf: &mut [u8]) -> Option<usize> {
        None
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

    #[test]
    fn what_waits_behind_a_refused_line_is_dropped() {
        let mut long = alloc::vec![b'x'; MAX_CMD_LEN + 1];
        long.extend_from_slice(b"\nrm *\n");
        for wire in [&long[..], b"cd /sd/caf\xc3\xa9\nrm *\n"] {
            assert_eq!(run_all(wire, |next| take_input(next)), [""]);
        }
    }
}
