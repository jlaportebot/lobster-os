//! Console abstraction — print! / println! macros using UART (AArch64)

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
use crate::drivers::uart::Uart10;
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Console writer that implements fmt::Write
struct ConsoleWriter;

/// Kernel-log writer: console output that is also recorded for `dmesg`.
struct LogWriter;

impl fmt::Write for LogWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        crate::klog::capture(s);
        LOG_SUPPRESS_DEPTH.fetch_add(1, Ordering::AcqRel);
        let res = ConsoleWriter.write_str(s);
        LOG_SUPPRESS_DEPTH.fetch_sub(1, Ordering::AcqRel);
        res
    }
}

impl fmt::Write for ConsoleWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        #[cfg(all(target_arch = "aarch64", not(feature = "std")))]
        Uart10::puts(s);
        #[cfg(all(target_arch = "x86_64", not(feature = "std")))]
        crate::arch::x86_64::console::serial_write_str(s);
        #[cfg(feature = "std")]
        let _ = s; // host test builds: swallow console output
        Ok(())
    }
}

/// Global mirror gate: when true, UART bytes are also mirrored to the graphical terminal.
/// Default false — kernel log output goes to serial + klog only, never the Terminal window.
static MIRROR_TO_TERMINAL: AtomicBool = AtomicBool::new(false);
/// Nesting depth of active `LogWriter` calls suppressing terminal mirroring (SMP-safe).
static LOG_SUPPRESS_DEPTH: AtomicUsize = AtomicUsize::new(0);

/// Returns whether terminal mirroring is currently enabled.
pub fn mirror_to_terminal_enabled() -> bool {
    MIRROR_TO_TERMINAL.load(Ordering::Acquire) && LOG_SUPPRESS_DEPTH.load(Ordering::Acquire) == 0
}

/// Enable terminal mirroring (for shell command output, prompt echo, etc.)
pub fn set_mirror_to_terminal(enabled: bool) {
    MIRROR_TO_TERMINAL.store(enabled, Ordering::Relaxed);
}

/// Run a closure with terminal mirroring enabled, then restore previous state.
pub fn with_terminal_mirror<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let prev = mirror_to_terminal_enabled();
    set_mirror_to_terminal(true);
    let result = f();
    set_mirror_to_terminal(prev);
    result
}

/// Initialize the console (UART must be initialized first)
pub fn init() {
    #[cfg(target_arch = "x86_64")]
    crate::arch::x86_64::console::init();
}

/// Run `write` with IRQs masked, then put the mask back as it was: a print
/// inside a syscall, a handler or a lock must not unmask interrupts.
fn with_irqs_masked(write: impl FnOnce()) {
    #[cfg(all(target_arch = "aarch64", not(feature = "std")))]
    let daif = crate::arch::cpu::irq_save();
    write();
    #[cfg(all(target_arch = "aarch64", not(feature = "std")))]
    crate::arch::cpu::irq_restore(daif);
}

/// Core print implementation — writes to UART with mirroring OFF (kernel log path).
#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    use core::fmt::Write;
    with_irqs_masked(|| {
        let _ = LogWriter.write_fmt(args);
    });
}

/// Core print implementation with terminal mirroring ON — writes to UART with mirroring enabled.
/// Use this for shell command output, user-typed echo, and prompts in the graphical Terminal window.
#[doc(hidden)]
pub fn _print_terminal(args: fmt::Arguments) {
    use core::fmt::Write;
    // The gate is saved and restored under the mask, so an interrupt that
    // prints never sees it half-switched.
    with_irqs_masked(|| {
        with_terminal_mirror(|| {
            let _ = ConsoleWriter.write_fmt(args);
        });
    });
}

/// Print to serial console (no newline) — kernel log path, no terminal mirror.
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {
        $crate::console::_print(format_args!($($arg)*))
    };
}

/// Print to serial console (with newline) — kernel log path, no terminal mirror.
#[macro_export]
macro_rules! println {
    () => {{
        $crate::console::_print(format_args!("\n"));
    }};
    ($($arg:tt)*) => {{
        $crate::console::_print(format_args!($($arg)*));
        $crate::console::_print(format_args!("\n"));
    }};
}

/// Print to serial console (no newline) — with terminal mirroring enabled.
/// Use for shell command output, keystroke echo, prompts that must appear in the GUI Terminal window.
#[macro_export]
macro_rules! print_terminal {
    ($($arg:tt)*) => {
        $crate::console::_print_terminal(format_args!($($arg)*))
    };
}

/// Print to serial console (with newline) — with terminal mirroring enabled.
/// Use for shell command output, keystroke echo, prompts that must appear in the GUI Terminal window.
#[macro_export]
macro_rules! println_terminal {
    () => {{
        $crate::console::_print_terminal(format_args!("\n"));
    }};
    ($($arg:tt)*) => {{
        $crate::console::_print_terminal(format_args!($($arg)*));
        $crate::console::_print_terminal(format_args!("\n"));
    }};
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn test_mirror_gate_defaults_to_false() {
        let _guard = crate::test_support::serial_guard();
        assert!(
            !mirror_to_terminal_enabled(),
            "Mirror gate should default to false"
        );
    }

    #[test]
    fn test_mirror_gate_set_get() {
        let _guard = crate::test_support::serial_guard();
        set_mirror_to_terminal(true);
        assert!(
            mirror_to_terminal_enabled(),
            "Mirror gate should be true after set(true)"
        );
        set_mirror_to_terminal(false);
        assert!(
            !mirror_to_terminal_enabled(),
            "Mirror gate should be false after set(false)"
        );
    }

    #[test]
    fn test_with_terminal_mirror_restores_state() {
        let _guard = crate::test_support::serial_guard();
        // Start with gate off
        set_mirror_to_terminal(false);
        assert!(!mirror_to_terminal_enabled());

        // Inside the closure, gate should be on
        let result = with_terminal_mirror(|| {
            assert!(
                mirror_to_terminal_enabled(),
                "Gate should be on inside closure"
            );
            42
        });
        assert_eq!(result, 42);

        // After closure, gate should be restored to off
        assert!(
            !mirror_to_terminal_enabled(),
            "Gate should be restored to off after closure"
        );

        // Test with gate initially on
        set_mirror_to_terminal(true);
        assert!(mirror_to_terminal_enabled());

        let result = with_terminal_mirror(|| {
            assert!(
                mirror_to_terminal_enabled(),
                "Gate should remain on inside closure"
            );
            100
        });
        assert_eq!(result, 100);

        // After closure, gate should be restored to on
        assert!(
            mirror_to_terminal_enabled(),
            "Gate should be restored to on after closure"
        );

        // Cleanup
        set_mirror_to_terminal(false);
    }

    #[test]
    fn test_print_macros_exist() {
        let _guard = crate::test_support::serial_guard();
        // These are compile-time checks — if they compile, the macros exist.
        print!("test");
        println!("test");
        print_terminal!("test");
        println_terminal!("test");
    }

    #[test]
    fn test_log_writer_suppresses_and_restores_terminal_mirror() {
        let _guard = crate::test_support::serial_guard();
        set_mirror_to_terminal(true);
        crate::console::_print(format_args!("[elf] kernel trace test"));
        assert!(
            mirror_to_terminal_enabled(),
            "LogWriter must restore mirror gate after suppressing it"
        );
        set_mirror_to_terminal(false);
    }
}
