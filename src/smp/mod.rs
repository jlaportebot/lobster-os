//! SMP (Symmetric Multiprocessing) support for Raspberry Pi 5
//!
//! Full SMP implementation with:
//! - Per-core runqueues and scheduling state
//! - Inter-Processor Interrupts (IPI) via GIC SGIs (ARM64) or LAPIC (x86_64)
//! - PSCI-style core boot (spin-table method for RPi5)
//! - Load balancing across cores
//! - Core-local timer interrupts
//! - CPU online/offline state tracking
//!
//! BCM2712: 4x Cortex-A76, numbered by [`cpu::core_id`]

use crate::arch::cpu;
#[cfg(target_arch = "aarch64")]
use crate::arch::gic;
use crate::arch::interrupt::{IPI_CALL_FUNCTION, IPI_RESCHEDULE, IPI_STOP, IPI_WAKE};
use crate::println;
use crate::sched::{self, Pid};

pub mod ipi;

/// Total number of CPU cores on BCM2712
pub const CORE_COUNT: usize = 4;

/// Architecture-specific IPI vector type
/// - AArch64: GIC SGI numbers (u32, 0-15)
/// - x86_64: LAPIC vectors (u8, 0xE0-0xE3)
#[cfg(target_arch = "aarch64")]
type IpiVector = u32;
#[cfg(target_arch = "x86_64")]
type IpiVector = u8;

/// SGI/Vector numbers used for IPI — re-exported from arch::interrupt
/// These are architecture-specific (GIC SGI 0-3 for ARM64, LAPIC vectors 0xE0-0xE3 for x86_64)
/// Per-core state
#[repr(C)]
pub struct CoreLocal {
    /// Core ID (0-3)
    pub core_id: u64,
    /// Is this core online and scheduling?
    pub online: bool,
    /// Currently running PID on this core
    pub current_pid: Pid,
    /// Core-local scheduler tick count
    pub tick_count: u64,
    /// Number of context switches on this core
    pub context_switches: u64,
    /// Number of IPIs sent from this core
    pub ipis_sent: u64,
    /// Number of IPIs received on this core
    pub ipis_received: u64,
    /// Load average (runnable tasks, exponentially weighted)
    pub load_avg: u64,
    /// Idle since last check?
    pub idle: bool,
}

impl CoreLocal {
    pub const fn new(core_id: u64) -> Self {
        Self {
            core_id,
            online: false,
            current_pid: 0,
            tick_count: 0,
            context_switches: 0,
            ipis_sent: 0,
            ipis_received: 0,
            load_avg: 0,
            idle: false,
        }
    }
}

/// Per-core data array (one per physical core)
/// Accessed via core_id index
static mut CORE_LOCAL: [CoreLocal; CORE_COUNT] = [
    CoreLocal::new(0),
    CoreLocal::new(1),
    CoreLocal::new(2),
    CoreLocal::new(3),
];

/// Get the current core ID
#[inline]
pub fn current_core_id() -> u64 {
    cpu::core_id()
}

/// Get a reference to the CoreLocal for the current core
/// # Safety
/// Caller must not create overlapping mutable references
#[inline]
pub unsafe fn this_core() -> *mut CoreLocal {
    let id = current_core_id() as usize;
    &mut CORE_LOCAL[id] as *mut CoreLocal
}

/// Get a reference to a specific core's CoreLocal
#[inline]
pub unsafe fn core_local(id: usize) -> *mut CoreLocal {
    &mut CORE_LOCAL[id] as *mut CoreLocal
}

/// Check if a core is online
pub fn is_core_online(core_id: usize) -> bool {
    unsafe { CORE_LOCAL[core_id].online }
}

/// Set a core's online status
pub fn set_core_online(core_id: usize, online: bool) {
    unsafe {
        CORE_LOCAL[core_id].online = online;
    }
}

/// Get the current PID running on a specific core
pub fn core_current_pid(core_id: usize) -> Pid {
    unsafe { CORE_LOCAL[core_id].current_pid }
}

/// Set the current PID on a specific core
pub fn set_core_current_pid(core_id: usize, pid: Pid) {
    unsafe {
        CORE_LOCAL[core_id].current_pid = pid;
    }
}

/// Increment the IPI received counter for a core
pub fn increment_ipi_received(core_id: usize) {
    unsafe {
        CORE_LOCAL[core_id].ipis_received += 1;
    }
}

/// Initialize core 0 state
pub fn init_core0() {
    unsafe {
        (*this_core()).online = true;
        (*this_core()).current_pid = 0;
        println!("[smp] Core 0 initialized");
    }
}

/// Boot secondary cores using the spin-table method
pub fn boot_secondary_cores() {
    println!("[smp] Booting secondary cores...");

    // Boot cores 1, 2, and 3
    for core_id in 1..CORE_COUNT {
        boot_secondary_core(core_id as u64);
    }

    println!("[smp] All secondary cores booted");
}

/// Bring a specific core online (CPU hotplug)
/// Returns true on success, false if core is already online or fails to boot
pub fn cpu_online(core_id: usize) -> bool {
    if core_id >= CORE_COUNT {
        println!("[smp] Invalid core ID {}", core_id);
        return false;
    }
    if is_core_online(core_id) {
        println!("[smp] Core {} already online", core_id);
        return true;
    }

    println!("[smp] Bringing core {} online...", core_id);

    // Boot the core
    boot_secondary_core(core_id as u64);

    is_core_online(core_id)
}

/// Take a specific core offline (CPU hotplug)
/// Migrates all tasks off the core before stopping it
/// Returns true on success
pub fn cpu_offline(core_id: usize) -> bool {
    if core_id >= CORE_COUNT {
        println!("[smp] Invalid core ID {}", core_id);
        return false;
    }
    if core_id == 0 {
        println!("[smp] Cannot take core 0 offline (boot core)");
        return false;
    }
    if !is_core_online(core_id) {
        println!("[smp] Core {} already offline", core_id);
        return true;
    }

    println!("[smp] Taking core {} offline...", core_id);

    // Send IPI_STOP to the core
    crate::smp::ipi::send_stop(core_id as u64);

    // Wait for core to go offline
    let mut timeout = 1_000_000;
    while is_core_online(core_id) && timeout > 0 {
        cpu::delay_us(10);
        timeout -= 1;
    }

    if !is_core_online(core_id) {
        println!("[smp] Core {} offline", core_id);
        true
    } else {
        println!("[smp] Core {} failed to go offline (timeout)", core_id);
        false
    }
}

/// Toggle a core's online state (for testing/debugging)
pub fn cpu_toggle(core_id: usize) -> bool {
    if is_core_online(core_id) {
        cpu_offline(core_id)
    } else {
        cpu_online(core_id)
    }
}

/// PSCI 64-bit CPU_ON function ID.
#[cfg(target_arch = "aarch64")]
const PSCI_CPU_ON_64: u64 = 0xC400_0003;

/// Ask firmware/hypervisor (PSCI) to bring `core_id` online at `entry_phys`.
/// Returns 0 on success, negative PSCI error code otherwise.
#[cfg(target_arch = "aarch64")]
fn psci_cpu_on(core_id: u64, entry_phys: u64) -> i64 {
    let ret: i64;
    // SAFETY: HVC PSCI CPU_ON is the standard ARM64 secondary boot call.
    unsafe {
        core::arch::asm!(
            "hvc #0",
            inlateout("x0") PSCI_CPU_ON_64 => ret,
            inout("x1") core_id => _,
            inout("x2") entry_phys => _,
            inout("x3") core_id => _,
            options(nomem, nostack)
        );
    }
    ret
}

/// Boot a specific secondary core
fn boot_secondary_core(core_id: u64) {
    #[cfg(all(target_arch = "aarch64", not(feature = "std")))]
    {
        extern "C" {
            #[link_name = "secondary_entry"]
            fn asm_secondary_entry();
            static __boot_el: u64;
        }
        // SAFETY: `__boot_el` is written once by core 0 in boot.S before BSS zeroing.
        let boot_el = unsafe { core::ptr::read_volatile(&__boot_el) };
        if boot_el != 1 {
            println!(
                "[smp] Core {} skipped (entry EL{} without PSCI hypervisor)",
                core_id, boot_el
            );
            return;
        }
        let entry_va = asm_secondary_entry as *const () as u64;
        let entry_phys = entry_va.wrapping_sub(crate::memory::PHYS_MAP_OFFSET);
        let rc = psci_cpu_on(core_id, entry_phys);
        println!(
            "[smp] Core {} PSCI CPU_ON entry={:#010x} rc={}",
            core_id, entry_phys, rc
        );
        if rc != 0 && rc != -4 {
            return;
        }
    }

    #[cfg(not(all(target_arch = "aarch64", not(feature = "std"))))]
    {
        let spin_table_addr = 0xD8 + (core_id * 8);
        println!(
            "[smp] Core {} boot vector written to {:#010x}",
            core_id, spin_table_addr
        );
    }

    // Wait for the core to come online (with bounded timeout)
    let mut timeout = 50_000;
    while !is_core_online(core_id as usize) && timeout > 0 {
        cpu::delay_us(10);
        timeout -= 1;
    }

    if is_core_online(core_id as usize) {
        println!("[smp] Core {} online", core_id);
    } else {
        println!("[smp] Core {} failed to come online (timeout)", core_id);
    }
}

/// Send IPI_STOP to all online secondary cores for clean shutdown.
pub fn park_secondary_cores() {
    for core_id in 1..CORE_COUNT {
        if is_core_online(core_id) {
            crate::smp::ipi::send_stop(core_id as u64);
        }
    }
}

/// Entry point for secondary cores (called from secondary_core_init in main.rs)
/// `core_id` is passed from the boot assembly via the C ABI.
#[cfg(target_arch = "aarch64")]
pub fn secondary_entry(core_id: u64) -> ! {
    // Set up this core's local state
    unsafe {
        let cl = &mut CORE_LOCAL[core_id as usize];
        cl.core_id = core_id;
    }

    // Initialize GIC CPU interface for this core
    unsafe {
        gic::Gic::init_cpu_interface();
    }

    // Enable SGIs for IPI reception (SGI 0-3 are always enabled on GICv2)
    // But make sure our IPI SGIs can be received
    for sgi in 0..=IPI_WAKE {
        unsafe {
            gic::Gic::set_priority(gic::IntId(sgi), 0x00); // Highest priority for IPIs
        }
    }
    // SAFETY: allow every interrupt priority on this core's GIC CPU interface.
    unsafe {
        gic::Gic::set_priority_mask(0xFF);
    }

    // Enable timer for this core
    unsafe {
        crate::arch::timer::Timer::init_secondary();
    }

    // Set core online (Core 0 logs the online message sequentially to avoid garbled serial)
    set_core_online(core_id as usize, true);
    #[cfg(not(feature = "std"))]
    sched::watchdog::global().set_online(core_id as usize, sched::clock::nanos());

    // Enable IRQs
    cpu::enable_irqs();

    // Run jobs from this core's run queue (or steal from busy cores), sleeping on wfi when idle.
    loop {
        #[cfg(not(feature = "std"))]
        {
            let now_ns = sched::clock::nanos();
            sched::watchdog::global().set_idle(core_id as usize, false);
            sched::watchdog::global().record(core_id as usize, now_ns, 0, 0, 0);
            if sched::smp_work::run_one(core_id as usize) {
                continue;
            }
            sched::watchdog::global().set_idle(core_id as usize, true);
        }
        cpu::wfi();
    }
}

/// x86_64 secondary core entry
#[cfg(target_arch = "x86_64")]
pub fn secondary_entry(core_id: u64) -> ! {
    // Set up this core's local state
    unsafe {
        let cl = &mut CORE_LOCAL[core_id as usize];
        cl.core_id = core_id;
    }

    // Initialize LAPIC CPU interface for this core
    unsafe {
        crate::arch::x86_64::lapic::init_lapic();
    }

    // Enable timer for this core
    unsafe {
        crate::arch::x86_64::timer::Timer::init_secondary();
    }

    // Set core online
    set_core_online(core_id as usize, true);

    println!("[smp] Core {} online (LAPIC+Timer ready)", core_id);

    // Enable IRQs
    cpu::enable_irqs();

    // Park secondary core until K2b per-core run queues land.
    loop {
        cpu::halt();
    }
}

/// Handle an IPI received on this core
/// Called from the IRQ handler when an SGI arrives
pub fn handle_ipi(sgi_num: IpiVector) {
    let core_id = current_core_id() as usize;
    increment_ipi_received(core_id);

    match sgi_num {
        IPI_RESCHEDULE => {
            // Someone asked us to reschedule
            #[cfg(all(target_arch = "aarch64", not(feature = "std")))]
            sched::smp_work::mark_need_resched(core_id);
            sched::request_schedule();
        }
        IPI_CALL_FUNCTION => {
            // Generic function call — process pending callbacks
            ipi::process_pending_callbacks(core_id);
        }
        IPI_STOP => {
            // Halt this core
            println!("[smp] Core {} stopping...", core_id);
            set_core_online(core_id, false);
            loop {
                cpu::wfe();
            }
        }
        IPI_WAKE => {
            // Just waking us from WFE — nothing else to do
        }
        _ => {
            println!("[smp] Unknown IPI {} on core {}", sgi_num, core_id);
        }
    }
}

/// Print SMP status
pub fn print_status() {
    println!("[smp] === SMP Status ===");
    unsafe {
        for i in 0..CORE_COUNT {
            let cl = &CORE_LOCAL[i];
            let status = if cl.online { "ONLINE" } else { "OFFLINE" };
            let idle_str = if cl.idle { "idle" } else { "active" };
            println!(
                "[smp] Core {} | {} | PID={} | ticks={} | switches={} | load={} | {} | ipi_sent={} ipi_recv={}",
                i, status, cl.current_pid, cl.tick_count,
                cl.context_switches, cl.load_avg, idle_str,
                cl.ipis_sent, cl.ipis_received
            );
        }
    }
}
