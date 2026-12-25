//! Exception handlers — called from assembly vector table in boot.S
//!
//! Handles:
//! - Synchronous exceptions at EL1 (kernel faults)
//! - SVC syscalls from EL0 (user → kernel)
//! - IRQs (hardware interrupts + timer-driven scheduling)
//! - FIQs (fast interrupts)
//! - SErrors (system errors)

use crate::arch::fatal::{self, Fault};
use crate::arch::gic;
use crate::println;
use crate::sched;

/// ESR_EL1.EC values (Exception Class)
const EC_SVC64: u32 = 0b010101; // SVC instruction from AArch64 (EL0 or EL1)
const EC_DATA_ABORT_LOW: u32 = 0b100100; // Data Abort from lower EL
const EC_INSN_ABORT_LOW: u32 = 0b100000; // Instruction Abort from lower EL
const EC_PC_ALIGN: u32 = 0b100010; // PC Alignment fault
const EC_SP_ALIGN: u32 = 0b100110; // SP Alignment fault
#[allow(dead_code)]
const EC_TRAP_FP: u32 = 0b111000;

/// SPSR.M of code running at EL1 on SP_EL0 (the kernel tasks).
const SPSR_MODE_EL1T: u64 = 0b0100;

/// Trap-frame word index of x30.
const FRAME_LR_WORD: usize = 30;
/// Trap-frame word index of SP_EL0 (byte offset 248).
const FRAME_SP_EL0_WORD: usize = 31;

/// The state of the interrupted kernel code, for the fatal report.
///
/// # Safety
/// `regs` must be the live trap frame.
unsafe fn kernel_fault(spsr: u64, elr: u64, esr: u64, far: u64, regs: *mut u64, sp: u64) -> Fault {
    // SAFETY: the caller passes the frame the vector just wrote.
    let (lr, sp_el0) = unsafe { (*regs.add(FRAME_LR_WORD), *regs.add(FRAME_SP_EL0_WORD)) };
    let sp = if spsr & 0xF == SPSR_MODE_EL1T {
        sp_el0
    } else {
        sp
    };
    Fault {
        spsr,
        elr,
        esr,
        far,
        sp,
        lr,
    }
}

/// What the report calls a stack that overflowed or went wild.
const BAD_STACK: &str = "kernel stack pointer out of range (stack overflow?)";

/// Report a fatal exception from EL1 and halt. `found_sp` is SP_EL1 as the
/// vector found it, before moving to the emergency stack.
///
/// # Safety
/// `regs` must be the live trap frame.
unsafe fn fatal_exception(
    spsr: u64,
    elr: u64,
    esr: u64,
    far: u64,
    regs: *mut u64,
    found_sp: u64,
    what: &str,
) -> ! {
    // SAFETY: the caller passes the frame the vector just wrote.
    let fault = unsafe { kernel_fault(spsr, elr, esr, far, regs, found_sp) };
    let what = if fatal::is_stack_overflow(found_sp) {
        BAD_STACK
    } else {
        what
    };
    fatal::halt(&fault, what)
}

/// Synchronous exception taken at EL1, SVC included: the kernel has no
/// recoverable faults (its accesses to user memory walk the page tables
/// first), so resuming would only repeat it. Runs on the emergency stack.
///
/// # Safety
/// Called from the vector with the live trap frame.
#[no_mangle]
pub unsafe extern "C" fn handle_sync_exception(
    spsr: u64,
    elr: u64,
    esr: u64,
    far: u64,
    regs: *mut u64,
    sp: u64,
) -> ! {
    // SAFETY: forwarded from the vector.
    unsafe { fatal_exception(spsr, elr, esr, far, regs, sp, fatal::cause(esr)) }
}

/// An IRQ or FIQ taken at EL1 with too little stack left for its handler; the
/// vector has already moved to the emergency stack. `sp` is the value it found.
///
/// # Safety
/// Called from the vector with the live trap frame.
#[no_mangle]
pub unsafe extern "C" fn handle_bad_stack(
    spsr: u64,
    elr: u64,
    esr: u64,
    far: u64,
    regs: *mut u64,
    sp: u64,
) -> ! {
    // SAFETY: forwarded from the vector.
    let fault = unsafe { kernel_fault(spsr, elr, esr, far, regs, sp) };
    fatal::halt(&fault, BAD_STACK)
}

/// Synchronous exception from EL0 — dispatches syscalls
#[no_mangle]
pub unsafe extern "C" fn handle_sync_exception_el0(
    spsr: u64,
    elr: u64,
    esr: u64,
    far: u64,
    regs: *mut u64,
) {
    let ec = ((esr >> 26) & 0x3F) as u32;
    let iss = (esr & 0x1FFFFFF) as u32;

    match ec {
        EC_SVC64 => {
            // SVC from EL0 — this is a syscall
            let svc_num = iss & 0xFFFF;

            // Extract syscall arguments from saved registers
            // Register save order in boot.S: x0-x30 on stack
            // x0=regs[0], x1=regs[1], ..., x8=regs[8], etc.
            let syscall_num = if !regs.is_null() {
                *regs.add(8) // x8 = syscall number
            } else {
                svc_num as u64
            };

            let mut args = [0u64; 6];
            if !regs.is_null() {
                args[0] = *regs.add(0); // x0
                args[1] = *regs.add(1); // x1
                args[2] = *regs.add(2); // x2
                args[3] = *regs.add(3); // x3
                args[4] = *regs.add(4); // x4
                args[5] = *regs.add(5); // x5
            }

            // Check for and deliver pending signals BEFORE running the syscall
            // This ensures signals interrupt syscalls properly (EINTR)
            // SAFETY: `regs` is a valid pointer to the current trap frame on the exception stack
            if unsafe {
                crate::sched::signal::deliver_pending_signals(regs as *mut crate::sched::TrapFrame)
            } {
                // Signal was delivered, ELR/SPSR/regs have been modified
                // Return to the signal handler instead of the original instruction
            } else {
                // No pending signals, dispatch the syscall
                crate::sched::syscall::set_current_trap_frame(regs as *mut crate::sched::TrapFrame);
                let ret = crate::sched::syscall::dispatch(syscall_num, &args);

                // Write return value back to x0 in the saved frame
                if !regs.is_null() {
                    *regs.add(0) = ret;
                }

                // Clear the trap frame pointer
                crate::sched::syscall::set_current_trap_frame(core::ptr::null_mut());
            }
        }
        EC_DATA_ABORT_LOW => {
            let wnr = (iss >> 6) & 1;
            let access_type = if wnr != 0 { "write" } else { "read" };
            println!(
                "[exception] EL0 Data Abort ({}) at ELR={:#018x} FAR={:#018x}",
                access_type, elr, far
            );
            // Route to page fault handler
            let is_write = wnr != 0;
            if !crate::sched::process::handle_page_fault(far, is_write) {
                // Could not handle - kill the process and return to kernel
                println!(
                    "[exception] Unhandled page fault, killing PID {}",
                    sched::current_pid()
                );
                sched::kill_current_and_exit(-1);
            }
        }
        EC_INSN_ABORT_LOW => {
            println!(
                "[exception] EL0 Instruction Abort at ELR={:#018x} FAR={:#018x}",
                elr, far
            );
            // This could be a page fault on instruction fetch
            if !crate::sched::process::handle_page_fault(far, false) {
                sched::kill_current_and_exit(-1);
            }
        }
        EC_PC_ALIGN | EC_SP_ALIGN => {
            println!("[exception] EL0 Alignment Fault at ELR={:#018x}", elr);
            sched::kill_current_and_exit(-1);
        }
        _ => {
            println!("[exception] EL0 exception at ELR={:#018x}", elr);
            println!(
                "[exception] ESR={:#018x} (EC={}, ISS={:#010x})",
                esr, ec, iss
            );
            println!("[exception] SPSR={:#018x} FAR={:#018x}", spsr, far);
            sched::kill_current_and_exit(-1);
        }
    }

    // Centralized cooperative exit check — runs for ALL exception types.
    // When set (by SYS_EXIT or kill_current_and_exit), the trap frame is
    // rewritten to return to the kernel code that launched the process.
    if crate::sched::cooperative_exit_pending() {
        crate::sched::clear_cooperative_exit();
        let is_slice = crate::sched::slice_yield_pending();
        crate::sched::clear_slice_yield();
        finish_cooperative_return(regs, elr, spsr, is_slice, None);
    }
}

/// EL1h, all DAIF masked (M=0b0101, DAIF=0xF): the SPSR used to resume the
/// kernel after a cooperative return.
const SPSR_KERNEL_RESUME: u64 = 0x3C5;

/// Trap-frame word index of ELR (byte offset 256). `regs` is `*mut u64`, so
/// `add()` counts elements, not bytes.
const FRAME_ELR_WORD: usize = 32;

/// Trap-frame word index of SPSR (byte offset 264).
const FRAME_SPSR_WORD: usize = 33;

/// Rewrite the EL0 trap frame so the eret lands back in the kernel main
/// loop (inside `run_and_wait`'s resume trampoline) instead of EL0.
///
/// For a slice end (`is_slice`) the EL0 context is persisted first so the
/// next `run_and_wait` resumes the app exactly where it stopped, and the
/// slice marker is returned; otherwise the exit code is returned and the
/// task is parked. `fp` carries an FP/SIMD snapshot taken at IRQ entry
/// (None when the vector registers are still the task's own).
///
/// # Safety
/// `regs` must be null or the live trap frame on the exception stack.
unsafe fn finish_cooperative_return(
    regs: *mut u64,
    elr: u64,
    spsr: u64,
    is_slice: bool,
    fp: Option<&sched::FpSnapshot>,
) {
    // S3: hard-mask IRQs for the ELR/SPSR rewrite + eret window. The arch
    // timer can otherwise land between the frame rewrite and the eret,
    // producing a PSTATE.IL-class UNDEF loop at the IRQ vector body. The
    // main loop re-enables IRQs after run_and_wait returns.
    // SAFETY: masking DAIF is always sound at EL1.
    unsafe {
        core::arch::asm!("msr DAIFSet, #0xF");
    }
    let kr = crate::sched::kernel_return_address();
    // SAFETY: caller guarantees `regs` is the live frame (or null).
    unsafe {
        if is_slice {
            crate::sched::save_slice_frame(crate::sched::current_pid(), regs, elr, spsr, fp);
        }
        if regs.is_null() {
            return;
        }
        // The resume trampoline returns this x0 to run_and_wait's caller.
        *regs.add(0) = if is_slice {
            crate::sched::SLICE_YIELD_MARKER as u64
        } else {
            crate::sched::coop_exit_code() as u64
        };
        // RESTORE_CONTEXT (boot.S) reloads ELR/SPSR from the frame, so the
        // kernel return must be written into the FRAME, not live msr's.
        *regs.add(FRAME_ELR_WORD) = kr;
        *regs.add(FRAME_SPSR_WORD) = SPSR_KERNEL_RESUME;
    }
    // Slices keep the task alive and parked too: main-loop work and tick
    // accounting must not be billed to the task that just yielded.
    crate::sched::set_current_pid(0);
}

/// IRQ taken from EL0 (boot.S saves FP/SIMD into `fp` first, because the
/// kernel is built with NEON and its own code would clobber the task's
/// vector registers). Services the interrupt exactly like `handle_irq`;
/// if it was the arch timer tick and the task's slice budget is spent,
/// ends the slice and returns to the main loop (O5.2).
///
/// # Safety
/// Called from the IRQ-lower-EL vector with a valid frame and FP snapshot.
#[no_mangle]
pub unsafe extern "C" fn handle_irq_el0(
    spsr: u64,
    elr: u64,
    esr: u64,
    far: u64,
    regs: *mut u64,
    fp: *const sched::FpSnapshot,
) {
    // SAFETY: forwarded unchanged from our own caller.
    let irq_id = unsafe { service_irq(spsr, elr, esr, far, regs) };
    if irq_id != TIMER_PPI || !sched::preempt_slice_due(spsr) {
        return;
    }
    // SAFETY: `fp` points at the snapshot boot.S just stored on the
    // exception stack; it outlives this call.
    let snapshot = unsafe { fp.as_ref() };
    // SAFETY: `regs` is the live frame passed by the vector.
    unsafe { finish_cooperative_return(regs, elr, spsr, true, snapshot) };
}

/// GIC interrupt of the EL1 physical timer (CNTP): QEMU's raspi5b wires it to
/// PPI 29, a BCM2712 to the architectural PPI 30.
pub const TIMER_PPI: u32 = if cfg!(feature = "qemu_raspi5b") {
    29
} else {
    30
};

/// The timer woke what was due; true when the old loop's tick was among it.
fn timer_alarms(taken: u64) -> bool {
    #[cfg(all(target_arch = "aarch64", not(feature = "std")))]
    return sched::thread::on_timer_irq(taken);
    #[cfg(not(all(target_arch = "aarch64", not(feature = "std"))))]
    false
}

/// INTIDs of the shared peripheral interrupts this handler serves.
#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
const UART_IRQ: u32 = crate::drivers::console_rx::UART_SPI.intid().0;
const BCM_TIMER_FIRST: u32 = gic::SpiId(64).intid().0;
const BCM_TIMER_LAST: u32 = gic::SpiId(67).intid().0;
const SDIO_IRQ: u32 = crate::drivers::sdio::SDIO2_IRQ.intid().0;

/// IRQ handler for IRQs taken at EL1 — hardware interrupts + timer ticks.
/// Kernel code is never preempted by the timer: this path always resumes
/// the interrupted EL1 context.
#[no_mangle]
pub unsafe extern "C" fn handle_irq(spsr: u64, elr: u64, esr: u64, far: u64, regs: *mut u64) {
    // SAFETY: forwarded unchanged from the vector.
    unsafe { service_irq(spsr, elr, esr, far, regs) };
}

/// Acknowledge, dispatch and EOI one IRQ. Returns the IRQ id, or
/// `u32::MAX` if the acknowledge was spurious.
unsafe fn service_irq(_spsr: u64, _elr: u64, _esr: u64, _far: u64, _regs: *mut u64) -> u32 {
    // Read first: `schedtest` measures wake latency from here.
    #[cfg(all(target_arch = "aarch64", not(feature = "std")))]
    let taken = sched::clock::ticks();
    #[cfg(not(all(target_arch = "aarch64", not(feature = "std"))))]
    let taken = 0;
    let irq_id = gic::Gic::acknowledge();

    if irq_id >= 1020 {
        return u32::MAX;
    }

    let _is_timer_irq = irq_id == TIMER_PPI || (64..=67).contains(&irq_id);

    match irq_id {
        0..=15 => {
            // SGI (Software Generated Interrupt) — these are IPIs
            crate::smp::handle_ipi(irq_id);
        }
        TIMER_PPI => {
            if !timer_alarms(taken) {
                gic::Gic::end_of_interrupt(irq_id);
                return u32::MAX;
            }
            // On QEMU raspi5b the bcm2712 wiring routes the EL1 physical
            // timer (CNTP) to PPI 29 — the BCM system-timer MMIO does not
            // exist there. On real hardware this is the BCM timer.
            static ARCH_TIMER_TICKS: core::sync::atomic::AtomicU64 =
                core::sync::atomic::AtomicU64::new(0);
            let n = ARCH_TIMER_TICKS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            if n < 5 {
                crate::println!("[irq] timer tick #{}", n);
            }
            #[cfg(not(feature = "qemu_raspi5b"))]
            crate::arch::timer::Timer::handle_irq();
            // Drive scheduler from timer tick
            sched::on_timer_tick();
            // Drive SMP per-core timer accounting + load balancing
            let core_id = crate::smp::current_core_id() as usize;
            crate::smp::runqueue::on_core_timer_tick(core_id);
            crate::smp::balance::on_timer_tick();
        }
        #[cfg(feature = "qemu_raspi5b")]
        30 => {
            // Virtual timer (CNTV) — bcm2712 wiring routes it to PPI 30.
            // Used when 'preempt on virt' selects the virtual timer.
            crate::arch::timer::Timer::handle_virt_timer_irq();
            sched::on_timer_tick();
            let core_id = crate::smp::current_core_id() as usize;
            crate::smp::runqueue::on_core_timer_tick(core_id);
        }
        #[cfg(all(target_arch = "aarch64", not(feature = "std")))]
        UART_IRQ => crate::drivers::console_rx::on_irq(),
        BCM_TIMER_FIRST..=BCM_TIMER_LAST => {
            crate::arch::timer::Timer::handle_bcm_timer_irq(irq_id - gic::SpiId(0).intid().0);
            // Also drive scheduler from BCM timer
            sched::on_timer_tick();
            // Drive SMP per-core timer accounting + load balancing
            let core_id = crate::smp::current_core_id() as usize;
            crate::smp::runqueue::on_core_timer_tick(core_id);
            crate::smp::balance::on_timer_tick();
        }
        SDIO_IRQ => {
            // SDIO2 interrupt (WiFi)
            crate::drivers::sdio::handle_interrupt();
            crate::drivers::wifi::handle_interrupt();
        }
        _ => {
            println!("[irq] Unhandled IRQ {}", irq_id);
        }
    }

    // In cooperative QEMU mode, do NOT call schedule() from the IRQ handler.
    // schedule() does eret (noreturn) which corrupts the main loop context.
    // User processes are run directly from the shell's 'run' command instead.
    #[cfg(not(feature = "qemu_raspi5b"))]
    if _is_timer_irq && sched::schedule_pending() {
        sched::clear_schedule_flag();
        sched::schedule();
    }

    gic::Gic::end_of_interrupt(irq_id);
    irq_id
}

/// FIQ handler
#[no_mangle]
pub unsafe extern "C" fn handle_fiq(_spsr: u64, _elr: u64, _esr: u64, _far: u64, _regs: *mut u64) {
    println!("[fiq] Unexpected FIQ!");
}

/// SError handler: the fault is asynchronous and the state unknown, so halt.
/// Runs on the emergency stack when taken at EL1.
///
/// # Safety
/// Called from the vector with the live trap frame.
#[no_mangle]
pub unsafe extern "C" fn handle_serror(
    spsr: u64,
    elr: u64,
    esr: u64,
    far: u64,
    regs: *mut u64,
    sp: u64,
) -> ! {
    // SAFETY: forwarded from the vector.
    unsafe { fatal_exception(spsr, elr, esr, far, regs, sp, "system error") }
}
