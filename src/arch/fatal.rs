//! The end of the line for a kernel fault: one report on the serial port, the
//! other cores stopped, this one halted. Nothing here returns, allocates or
//! takes a lock, because any of the kernel's own state may be what broke.

use core::fmt::Write;
use core::ops::Range;
use core::sync::atomic::{AtomicU8, Ordering};

use crate::drivers::uart::Uart10;
use crate::memory::{PAGE_SIZE, PHYS_MAP_OFFSET};
use crate::smp::CORE_COUNT;

/// Return addresses a report lists at most.
const BACKTRACE_DEPTH: usize = 8;
/// Stack words searched for them.
const SCAN_WORDS: u64 = 2048;

/// Bytes of a saved trap frame (boot.S `SAVE_CONTEXT`).
pub const FRAME_BYTES: u64 = 272;

/// Faults each core has taken on the way down.
static FAULTS: [AtomicU8; CORE_COUNT] = [const { AtomicU8::new(0) }; CORE_COUNT];

/// The state of the faulting code.
#[derive(Clone, Copy, Debug)]
pub struct Fault {
    /// Saved program status.
    pub spsr: u64,
    /// Faulting instruction.
    pub elr: u64,
    /// Syndrome.
    pub esr: u64,
    /// Faulting address.
    pub far: u64,
    /// Stack pointer at the fault.
    pub sp: u64,
    /// Link register at the fault.
    pub lr: u64,
}

/// What kind of exception the syndrome `esr` reports.
#[must_use]
pub fn cause(esr: u64) -> &'static str {
    let is_write = esr & (1 << 6) != 0;
    match (esr >> 26) & 0x3F {
        0x00 => "undefined instruction",
        0x15 => "supervisor call",
        0x21 => "instruction abort",
        0x22 => "misaligned program counter",
        0x25 if is_write => "data abort (write)",
        0x25 => "data abort (read)",
        0x26 => "misaligned stack pointer",
        0x3C => "breakpoint",
        _ => "unexpected exception",
    }
}

/// True when `sp` lies outside `stack`, or so close to the guard below it that
/// not even a trap frame fits.
#[must_use]
fn overflowed(sp: u64, stack: &Range<u64>) -> bool {
    sp < stack.start + FRAME_BYTES || sp > stack.end
}

/// The usable part of the stack this core is running on.
#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
fn core_stack(core: usize) -> Range<u64> {
    crate::sched::kstack::stack_of_core(core)
}

/// Host builds have no kernel stack.
#[cfg(not(all(target_arch = "aarch64", not(feature = "std"))))]
fn core_stack(_core: usize) -> Range<u64> {
    0..u64::MAX
}

/// True when `sp`, found by an exception vector, shows that this core's stack
/// has overflowed or the stack pointer has gone wild.
#[must_use]
pub fn is_stack_overflow(sp: u64) -> bool {
    let core = crate::smp::current_core_id() as usize % CORE_COUNT;
    overflowed(sp, &core_stack(core))
}

/// True for BL and BLR, the instructions that leave a return address.
fn is_call(instruction: u32) -> bool {
    instruction & 0xFC00_0000 == 0x9400_0000 || instruction & 0xFFFF_FC1F == 0xD63F_0000
}

/// The words of a stack that point just past a call in `text`. Without frame
/// pointers this is the call chain, possibly with stale entries.
fn return_addresses<'a>(
    words: impl Iterator<Item = u64> + 'a,
    text: Range<u64>,
    instruction_at: impl Fn(u64) -> u32 + 'a,
) -> impl Iterator<Item = u64> + 'a {
    words.filter(move |&word| {
        word % 4 == 0 && word > text.start && word <= text.end && is_call(instruction_at(word - 4))
    })
}

/// Serial output that takes no lock.
struct Serial;

impl Write for Serial {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        Uart10::puts(text);
        Ok(())
    }
}

/// Report `fault` once and halt. A fault raised while reporting gets one fixed
/// line, and one raised by that line nothing at all, so no loop is possible.
pub fn halt(fault: &Fault, what: &str) -> ! {
    crate::arch::cpu::disable_irqs();
    let core = crate::smp::current_core_id() as usize % CORE_COUNT;
    match FAULTS[core].fetch_add(1, Ordering::SeqCst) {
        0 => {
            stop_other_cores(core);
            report(fault, what, core);
        }
        1 => Uart10::puts("\nKERNEL FATAL: fault while reporting a fault, halted\n"),
        _ => {}
    }
    loop {
        crate::arch::cpu::wfe();
    }
}

fn stop_other_cores(this_core: usize) {
    for core in (0..CORE_COUNT).filter(|&c| c != this_core) {
        if crate::smp::is_core_online(core) {
            crate::smp::ipi::send_stop(core as u64);
        }
    }
}

fn report(fault: &Fault, what: &str, core: usize) {
    crate::console::set_mirror_to_terminal(false);
    let Fault {
        spsr,
        elr,
        esr,
        far,
        sp,
        lr,
    } = *fault;
    let pid = crate::sched::current_pid();
    // Writing to the serial port cannot fail.
    let _ = write!(
        Serial,
        "\nKERNEL FATAL: {what}\n  ELR={elr:#018x} FAR={far:#018x} SP={sp:#018x}\n  \
         ESR={esr:#018x} SPSR={spsr:#018x} LR={lr:#018x}\n  core={core} pid={pid}\n  \
         "
    );
    print_thread(core);
    Uart10::puts("  backtrace:");
    print_backtrace(sp);
    Uart10::puts("\n  halted\n");
}

/// The thread that was running.
#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
fn print_thread(core: usize) {
    let (number, name) = crate::sched::kstack::running(core);
    let length = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    let name = core::str::from_utf8(&name[..length]).unwrap_or("?");
    let _ = writeln!(Serial, "thread={number} '{name}'");
}

/// Host builds have no threads.
#[cfg(not(all(target_arch = "aarch64", not(feature = "std"))))]
fn print_thread(_core: usize) {}

/// True when the kernel half maps `va`, so reading it cannot fault.
fn is_readable(va: u64) -> bool {
    // SAFETY: the walk only reads the kernel's static tables.
    va >= PHYS_MAP_OFFSET && unsafe { crate::memory::mmu::translate(va) }.is_some()
}

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
fn print_backtrace(sp: u64) {
    extern "C" {
        static __text_start: u8;
        static __text_end: u8;
    }
    let text = core::ptr::addr_of!(__text_start) as u64..core::ptr::addr_of!(__text_end) as u64;
    // An overflowed stack pointer sits in the guard page: start above it.
    let mut bottom = sp & !7;
    if !is_readable(bottom) {
        bottom = (bottom & !(PAGE_SIZE - 1)).wrapping_add(PAGE_SIZE);
    }
    let words = (0..SCAN_WORDS)
        .map(|i| bottom.wrapping_add(i * 8))
        .take_while(|&va| is_readable(va))
        // SAFETY: the address was just checked to be mapped.
        .map(|va| unsafe { core::ptr::read_volatile(va as *const u64) });
    // SAFETY: the filter only asks for addresses inside kernel text.
    let instruction_at = |va: u64| unsafe { core::ptr::read_volatile(va as *const u32) };
    for address in return_addresses(words, text, instruction_at).take(BACKTRACE_DEPTH) {
        let _ = write!(Serial, " {address:#x}");
    }
}

/// Host builds have no kernel stack to search.
#[cfg(not(all(target_arch = "aarch64", not(feature = "std"))))]
fn print_backtrace(_sp: u64) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_syndrome_names_the_fault() {
        assert_eq!(cause(0x9600_0047), "data abort (write)");
        assert_eq!(cause(0x9600_0004), "data abort (read)");
        assert_eq!(cause(0x8600_0004), "instruction abort");
        assert_eq!(cause(0x0200_0000), "undefined instruction");
    }

    #[test]
    fn a_stack_overflow_is_a_pointer_outside_the_stack_or_a_frame_from_its_guard() {
        let stack = 0x2000..0x6000;
        for sp in [
            0,
            0x1FF0,
            0x2000,
            0x2000 + FRAME_BYTES - 16,
            0x6010,
            u64::MAX,
        ] {
            assert!(overflowed(sp, &stack), "{sp:#x}");
        }
        for sp in [0x2000 + FRAME_BYTES, 0x2200, 0x3000, 0x6000] {
            assert!(!overflowed(sp, &stack), "{sp:#x}");
        }
    }

    #[test]
    fn a_supervisor_call_in_the_kernel_is_named() {
        assert_eq!(cause(0x5600_0000), "supervisor call");
    }

    #[test]
    fn only_words_following_a_call_are_return_addresses() {
        const BL: u32 = 0x9400_0010;
        const BLR_X8: u32 = 0xD63F_0100;
        const RET: u32 = 0xD65F_03C0;
        let text = 0x1000..0x2000;
        let instruction_at = |va: u64| match va {
            0x1100 => BL,
            0x1200 => BLR_X8,
            _ => RET,
        };
        let stack = [0x1104, 7, 0x1204, 0x1304, 0x1105, 0x9004];
        let found: Vec<u64> = return_addresses(stack.into_iter(), text, instruction_at).collect();
        assert_eq!(found, [0x1104, 0x1204]);
    }
}
