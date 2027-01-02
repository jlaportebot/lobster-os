//! LobsterOS — Bare-metal Rust OS for Raspberry Pi 5 (BCM2712)
//!
//! This crate provides the core kernel functionality as a library,
//! enabling unit testing and integration testing on host.

#![cfg_attr(not(feature = "std"), no_std)]
#![allow(
    static_mut_refs,
    clippy::manual_div_ceil,
    clippy::missing_safety_doc,
    clippy::needless_range_loop,
    clippy::unnecessary_cast
)]

extern crate alloc;

// Core modules available on all targets (stubbed for x86_64)
pub mod arch;
pub mod clock;
pub mod config;
pub mod console;
pub mod ipc;
pub mod klog;
pub mod memory;
pub mod net;
pub mod panic_handler;
#[cfg(target_arch = "aarch64")]
pub mod panic_recovery;
pub mod security;
pub mod sync;
pub mod syslog;
pub mod terminal;
#[cfg(all(test, feature = "std"))]
pub(crate) mod test_support;
pub mod vfs;

// AArch64-specific modules
#[cfg(target_arch = "aarch64")]
pub mod apps;
pub mod clipboard;
pub mod cmdline;
#[cfg(target_arch = "aarch64")]
pub mod display;
#[cfg(target_arch = "aarch64")]
pub mod drivers;
#[cfg(target_arch = "aarch64")]
pub mod dtb;
#[cfg(target_arch = "aarch64")]
pub mod fs;
#[cfg(target_arch = "aarch64")]
pub mod pkg;
pub mod platform;
#[cfg(target_arch = "aarch64")]
pub mod sched;
#[cfg(target_arch = "aarch64")]
pub mod shell;
#[cfg(target_arch = "aarch64")]
pub mod smp;
#[cfg(target_arch = "aarch64")]
pub mod usb;
#[cfg(target_arch = "aarch64")]
pub mod users;
#[cfg(target_arch = "aarch64")]
pub mod wm;

// x86_64 stubs for host testing
#[cfg(target_arch = "x86_64")]
pub mod sched {

    #[path = "uaccess.rs"]
    pub mod uaccess;

    pub const MAX_TASKS: usize = 32;
    pub const TICK_MS: u64 = 10;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
    pub enum Priority {
        Low = 0,
        #[default]
        Normal = 1,
        High = 2,
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum TaskState {
        Created,
        Ready,
        Running,
        Blocked,
        Zombie,
    }

    pub type Pid = u64;

    #[derive(Clone, Copy)]
    pub struct Task {
        pub pid: Pid,
        pub state: TaskState,
        pub priority: Priority,
        pub is_user: bool,
        pub ipc_ns: u32,
        /// Bitmask of pending signals (bit N = signal N). Host stub: unused.
        pub pending_signals: u64,
        /// Root page-table physical address. Host stub: always 0.
        pub ttbr0_phys: u64,
        /// Real user/group IDs (host stub: root).
        pub uid: u32,
        pub gid: u32,
        /// Effective user/group IDs (host stub: root).
        pub euid: u32,
        pub egid: u32,
        /// Supplementary groups (host stub: none).
        pub groups: [u32; 4],
        pub group_count: u32,
    }

    pub static mut TASK_TABLE: [Option<Task>; MAX_TASKS] = [None; MAX_TASKS];

    pub fn find_task_index(pid: Pid) -> Option<usize> {
        unsafe {
            TASK_TABLE
                .iter()
                .position(|t| t.as_ref().map(|task| task.pid == pid).unwrap_or(false))
        }
    }

    pub fn current_pid() -> Pid {
        1
    }

    pub fn spawn_from_path(_path: &str, _priority: Priority) -> Result<Pid, &'static str> {
        Err("not implemented on x86_64")
    }

    pub fn task_count() -> usize {
        0
    }

    /// x86_64 host-test stub: no timer-driven scheduler on the host.
    pub fn on_timer_tick() {}

    /// x86_64 host-test stub: nothing to kill on the host.
    pub fn kill(_pid: Pid) -> Result<(), &'static str> {
        Err("not implemented on x86_64")
    }

    /// x86_64 host-test stub: no OOM victims on the host.
    pub fn get_oom_victim() -> Option<Pid> {
        None
    }

    pub mod dlinker {}
    pub mod elf {}
    pub mod init {}
    pub mod process {
        /// x86_64 host-test stub: no address spaces to map SHM into.
        pub fn mmap_shm(
            _ttbr0: u64,
            _base_phys: u64,
            _size_pages: usize,
            _writable: bool,
        ) -> Option<u64> {
            None
        }
        /// x86_64 host-test stub: nothing faults on the host.
        pub fn handle_page_fault(_va: u64, _is_write: bool) -> bool {
            false
        }
    }
    pub mod signal {
        pub const SIGKILL: u32 = 9;
        /// x86_64 host-test stub: no EL0 tasks to signal on the host.
        pub fn kill(_pid: super::Pid, _sig: u32) -> Result<(), &'static str> {
            Err("not implemented on x86_64")
        }
    }
    pub mod syscall {
        /// x86_64 host-test stub: syscall dispatch is aarch64-only.
        pub fn dispatch(_nr: u64, _a: u64, _b: u64, _c: u64, _d: u64, _e: u64, _f: u64) -> u64 {
            0
        }
    }
}

#[cfg(target_arch = "x86_64")]
pub mod display {
    pub mod console {
        pub const WHITE: u32 = 0xFFFFFFFF;
        pub const BLACK: u32 = 0xFF000000;
        pub const RED: u32 = 0xFFFF0000;
        pub const GREEN: u32 = 0xFF00FF00;
        pub const BLUE: u32 = 0xFF0000FF;
        pub const CYAN: u32 = 0xFF00FFFF;
        pub const YELLOW: u32 = 0xFFFFFF00;
        pub const MAGENTA: u32 = 0xFFFF00FF;
        pub const GRAY: u32 = 0xFF808080;
        pub const LIGHT_GRAY: u32 = 0xFFC0C0C0;
        pub const DARK_GRAY: u32 = 0xFF404040;
        pub const CHAR_WIDTH: usize = 8;
        pub const CHAR_HEIGHT: usize = 16;
    }
    pub mod fb {
        pub struct FramebufferInfo {
            pub width: usize,
            pub height: usize,
            pub pitch: usize,
            pub bpp: usize,
            pub fb_addr: u64,
            pub fb_size: usize,
        }
        impl Default for FramebufferInfo {
            fn default() -> Self {
                Self::new()
            }
        }

        impl FramebufferInfo {
            pub const fn new() -> Self {
                Self {
                    width: 0,
                    height: 0,
                    pitch: 0,
                    bpp: 0,
                    fb_addr: 0,
                    fb_size: 0,
                }
            }
        }
        pub fn get_info() -> FramebufferInfo {
            FramebufferInfo::new()
        }
        pub fn init(
            _width: usize,
            _height: usize,
            _bpp: usize,
        ) -> Result<FramebufferInfo, &'static str> {
            Ok(FramebufferInfo::new())
        }
    }
    pub mod graphics {
        pub fn draw_rect(_x: usize, _y: usize, _w: usize, _h: usize, _color: u32) {}
        pub fn draw_rect_outline(_x: usize, _y: usize, _w: usize, _h: usize, _color: u32) {}
        pub fn draw_text(_x: usize, _y: usize, _text: &str, _fg: u32, _bg: u32) {}
        pub fn draw_line(_x1: usize, _y1: usize, _x2: usize, _y2: usize, _color: u32) {}
        pub fn draw_circle(_x: usize, _y: usize, _r: usize, _color: u32) {}
        pub fn fill_region(_x: usize, _y: usize, _w: usize, _h: usize, _color: u32) {}
        pub fn blit(
            _src_x: usize,
            _src_y: usize,
            _dst_x: usize,
            _dst_y: usize,
            _w: usize,
            _h: usize,
        ) {
        }
    }
    pub mod logo {
        pub fn draw_splash(_info: crate::display::fb::FramebufferInfo) {}
        pub fn draw_ascii_logo() {}
    }
}

#[cfg(target_arch = "x86_64")]
pub mod usb {
    pub mod hid {
        pub fn scancode_to_ascii(_scancode: u8, _shift: bool) -> Option<char> {
            None
        }
    }
    pub mod xhci {}
}

#[cfg(target_arch = "x86_64")]
pub mod smp {
    pub fn current_core_id() -> u32 {
        0
    }
    pub mod runqueue {
        pub fn on_core_timer_tick(_core_id: usize) {}
    }
    pub mod balance {
        pub fn on_timer_tick() {}
    }
}

// Re-export commonly used types for testing
pub use crate::memory::{PhysAddr, VirtAddr, PAGE_SIZE};
pub use crate::sync::Spinlock;

// Linker symbols for kernel boundaries (defined in linker script)
extern "C" {
    static __kernel_end: u64;
}

/// The usable RAM listed by the device tree mapped at `dtb`.
#[cfg(target_arch = "aarch64")]
fn usable_ram_of(dtb: u64) -> crate::memory::ramlist::Ram {
    use crate::memory::{devmap, ramlist};
    // SAFETY: `dtb::parse` accepted the tree, so its header is readable.
    let head = unsafe { core::slice::from_raw_parts(dtb as *const u8, 8) };
    let size = ramlist::blob_size(head).expect("[boot] no device tree");
    // SAFETY: the firmware placed `size` bytes of device tree here.
    let blob = unsafe { core::slice::from_raw_parts(dtb as *const u8, size) };
    let blob_at = crate::memory::virt_to_phys(crate::memory::VirtAddr::new(dtb))
        .expect("[boot] device tree outside the linear map");
    let ram =
        ramlist::usable_ram(blob, blob_at.0, devmap::WINDOWS).expect("[boot] bad device tree");
    assert!(
        ram.mapped.end() != 0,
        "[boot] the device tree lists no usable RAM"
    );
    ram
}

/// MMU, frame allocator and heap. The RAM lists live in this frame, not in
/// `kernel_main`'s, because there is no heap for them yet.
#[cfg(target_arch = "aarch64")]
#[inline(never)]
fn init_memory(dtb: u64) {
    // 6. Memory Management (Phase 2) — enable MMU
    let kernel_phys_start = 0x80000u64; // kernel8.img load address
    let kernel_end_virt =
        crate::memory::VirtAddr::new(unsafe { &__kernel_end as *const u64 as u64 });
    let kernel_end = crate::memory::virt_to_phys(kernel_end_virt)
        .expect("[boot] kernel image outside the linear map")
        .0;
    let kernel_size = kernel_end - kernel_phys_start;
    // The RAM to map and allocate from, taken from the device tree once.
    let ram = usable_ram_of(dtb);
    let ram_size = ram.mapped.end();

    crate::println!(
        "[boot] Kernel: {:#010x}..{:#010x} ({} KB)",
        kernel_phys_start,
        kernel_end,
        kernel_size / 1024
    );

    // Initialize MMU (this will set up page tables and enable virtual memory)
    unsafe {
        crate::memory::mmu::init(ram.mapped.as_slice());

        // Now running with virtual memory enabled!
        // Switch to high VA kernel addresses (the identity map is still there
        // for transition, but we'll use the direct phys map from now on)

        // Initialize frame allocator
        crate::memory::frame_alloc::init(ram.free.as_slice(), kernel_end);

        // Initialize heap
        crate::println!("[boot] About to init heap...");
        crate::memory::heap::init();
        crate::println!("[boot] Heap init done.");
    }

    register_memory_regions(kernel_phys_start, kernel_size, ram_size);

    crate::println!("[boot] Memory regions registered, continuing boot...");
}

/// Record the kernel's fixed regions for the memory map.
#[cfg(target_arch = "aarch64")]
#[inline(never)]
fn register_memory_regions(kernel_phys_start: u64, kernel_size: u64, ram_size: u64) {
    // SAFETY: called once, from `init_memory` on core 0 before anything
    // else runs, so nothing reads the region table meanwhile.
    unsafe {
        // Register memory regions for the memory map
        crate::println!("[boot] About to register memory regions...");
        crate::println!(
            "[boot] KERNEL_IMAGE_START = {:#018x}",
            crate::memory::KERNEL_IMAGE_START
        );
        crate::println!("[boot] HEAP_START = {:#018x}", crate::memory::HEAP_START);
        crate::println!("[boot] Creating region struct...");
        let region = crate::memory::vmem::MemoryRegion {
            virt_start: crate::memory::VirtAddr::new(crate::memory::KERNEL_IMAGE_START),
            phys_start: crate::memory::PhysAddr::new(kernel_phys_start),
            size: kernel_size,
            flags: crate::memory::vmem::PTE_KERNEL_CODE,
            name: "kernel",
        };
        crate::println!("[boot] Region struct created, registering...");
        crate::memory::vmem::register_region(region);
        crate::println!("[boot] Region 1 registered.");
        crate::println!("[boot] Registering region 2 (phys-map)...");
        crate::memory::vmem::register_region(crate::memory::vmem::MemoryRegion {
            virt_start: crate::memory::VirtAddr::new(crate::memory::PHYS_MAP_OFFSET),
            phys_start: crate::memory::PhysAddr::new(0),
            size: ram_size,
            flags: crate::memory::vmem::PTE_KERNEL_DATA,
            name: "phys-map",
        });
        crate::println!("[boot] Region 2 registered.");
        crate::println!("[boot] Registering region 3 (vmalloc)...");
        crate::memory::vmem::register_region(crate::memory::vmem::MemoryRegion {
            virt_start: crate::memory::VirtAddr::new(crate::memory::HEAP_START),
            phys_start: crate::memory::PhysAddr::new(0), // dynamically mapped
            size: 0,                                     // grown on demand by slab vmalloc
            flags: crate::memory::vmem::PTE_KERNEL_DATA,
            name: "vmalloc",
        });
        crate::println!("[boot] Region 3 registered.");
        crate::println!("[boot] Registering region 4 (devices)...");
        crate::memory::vmem::register_region(crate::memory::vmem::MemoryRegion {
            virt_start: crate::memory::VirtAddr::new(crate::memory::devmap::mmio(
                crate::memory::devmap::SOC_PHYS_BASE,
            )),
            phys_start: crate::memory::PhysAddr::new(crate::memory::devmap::SOC_PHYS_BASE),
            size: crate::memory::devmap::SOC_PHYS_SIZE,
            flags: crate::memory::vmem::PTE_DEVICE,
            name: "devices",
        });
        crate::println!("[boot] Region 4 registered.");
    }
}

/// Print the memory map and try one heap and one frame allocation.
#[cfg(target_arch = "aarch64")]
#[inline(never)]
fn test_allocators() {
    // Print memory map
    crate::memory::vmem::print_memory_map();
    crate::println!("[boot] Memory map printed, continuing...");

    // Test heap allocation
    crate::println!("[heap] Testing allocation...");
    unsafe {
        use core::alloc::{GlobalAlloc, Layout};
        let layout = Layout::from_size_align(256, 8).unwrap();
        let ptr = crate::memory::heap::LobsterAllocator.alloc(layout);
        if !ptr.is_null() {
            crate::println!("[heap] 256-byte allocation at {:#018x}: OK!", ptr as u64);
            // Write test pattern
            for i in 0u8..=255u8 {
                core::ptr::write_volatile(ptr.add(i as usize), i);
            }
            // Verify
            let mut ok = true;
            for i in 0u8..=255u8 {
                if core::ptr::read_volatile(ptr.add(i as usize)) != i {
                    ok = false;
                    break;
                }
            }
            if ok {
                crate::println!("[heap] Read/write test: PASSED!");
            } else {
                crate::println!("[heap] Read/write test: FAILED!");
            }
            crate::memory::heap::LobsterAllocator.dealloc(ptr, layout);
            crate::println!("[heap] Deallocation: OK!");
        } else {
            crate::println!("[heap] 256-byte allocation: FAILED!");
        }
    }

    crate::memory::heap::print_stats();

    // Frame allocator test
    crate::println!("[frame-alloc] Testing frame allocation...");
    if let Some(frame) = crate::memory::frame_alloc::allocate_frame() {
        crate::println!("[frame-alloc] Allocated frame at {:#010x}: OK!", frame.0);
        crate::memory::frame_alloc::deallocate_frame(frame);
        crate::println!("[frame-alloc] Deallocated: OK!");
    }
    let (total, allocated, first_free) = crate::memory::frame_alloc::stats();
    crate::println!(
        "[frame-alloc] Stats: {}/{} frames used, first free at frame {}",
        allocated,
        total,
        first_free
    );
}

/// Framebuffer, text console and boot splash, or UART only without one.
#[cfg(target_arch = "aarch64")]
#[inline(never)]
fn init_display() {
    // 7. Initialize framebuffer display
    // On QEMU raspi5b, the property mailbox IS emulated — initialize fb.
    #[cfg(all(feature = "qemu", not(feature = "qemu_raspi5b")))]
    let info = {
        crate::println!("[display] QEMU mode (raspi4b): no framebuffer (UART only)");
        crate::display::logo::draw_ascii_logo();
        crate::display::fb::get_info()
    };
    #[cfg(feature = "qemu_raspi5b")]
    let info = {
        crate::println!("[display] QEMU mode (raspi5b): initializing framebuffer...");
        const DEFAULT_RESOLUTION: (u32, u32) = (1920, 1080);
        let (width, height) =
            crate::drivers::lobster_sys::preferred_resolution().unwrap_or(DEFAULT_RESOLUTION);
        if let Some((epoch_secs, utc_offset)) = crate::drivers::lobster_sys::wall_clock() {
            let uptime_ms = crate::arch::ArchTimer::uptime_ms();
            crate::clock::set_boot_time(epoch_secs, uptime_ms, utc_offset);
            crate::println!("[clock] wall clock set from host: epoch={}", epoch_secs);
        }
        match crate::display::fb::init(width, height, 32) {
            Ok(info) => info,
            Err(e) => {
                crate::println!(
                    "[display] Framebuffer init failed: {:?}, falling back to UART only",
                    e
                );
                crate::display::fb::get_info()
            }
        }
    };
    #[cfg(not(feature = "qemu_raspi5b"))]
    let info = {
        crate::println!("[display] Initializing framebuffer...");
        match crate::display::fb::init(1920, 1080, 32) {
            Ok(info) => info,
            Err(_) => match crate::display::fb::init(640, 480, 32) {
                Ok(info) => info,
                Err(_) => crate::display::fb::get_info(),
            },
        }
    };
    if info.width > 0 {
        crate::display::console::init(info);
        crate::display::logo::draw_splash(info);
        crate::display::logo::draw_ascii_logo();
        crate::println!("[display] Framebuffer + console ready");

        // Initialize boot splash screen
        crate::display::splash::init();
        crate::display::splash::update_progress(1, "Display initialized");
    } else {
        crate::println!("[display] No framebuffer available (UART only)");
        #[cfg(not(feature = "qemu_raspi5b"))]
        crate::display::logo::draw_ascii_logo();
    }
}

/// VFS, persistent disk and the programs embedded in the kernel. Returns
/// whether the persistent disk is mounted.
#[cfg(target_arch = "aarch64")]
#[inline(never)]
fn init_filesystem() -> bool {
    // 8. Initialize filesystem
    crate::println!("[fs] Initializing VFS...");
    crate::vfs::api::init();
    crate::println!("[fs] VFS initialized");
    crate::display::splash::update_progress(2, "Filesystem ready");

    // 8-disk. Persistent disk + prefix map (/etc, /var, /usr, /apps, /opt,
    // /root, /home, /bin onto /sd) before anything touches those paths.
    #[cfg(feature = "qemu_raspi5b")]
    let disk_mounted = crate::fs::boot_disk::mount();

    // 8a. Embed prebuilt user programs into VFS
    // This makes `run /bin/hello` work out-of-the-box for testing EL0 execution
    {
        // Create /bin directory
        let _ = crate::vfs::api::create_dir("/bin");
        // Embed the cross-compiled C hello program
        let hello_elf = include_bytes!("../tools/hello_lobster.bin");
        match crate::vfs::api::write_file_if_changed("/bin/hello", hello_elf) {
            Ok(_) => crate::println!("[fs] Embedded /bin/hello ({} bytes)", hello_elf.len()),
            Err(e) => crate::println!("[fs] Failed to embed /bin/hello: {:?}", e),
        }

        // Embed a C source file for testing in-emulator compilation
        let hello_c = include_str!("../tools/hello_cc.c");
        match crate::vfs::api::write_file_if_changed("/bin/hello.c", hello_c.as_bytes()) {
            Ok(_) => crate::println!("[fs] Embedded /bin/hello.c ({} bytes)", hello_c.len()),
            Err(e) => crate::println!("[fs] Failed to embed /bin/hello.c: {:?}", e),
        }

        // Embed a libc test source file
        let libc_test_c = include_str!("../tools/libc/test_full.c");
        match crate::vfs::api::write_file_if_changed("/bin/libc_test.c", libc_test_c.as_bytes()) {
            Ok(_) => crate::println!(
                "[fs] Embedded /bin/libc_test.c ({} bytes)",
                libc_test_c.len()
            ),
            Err(e) => crate::println!("[fs] Failed to embed /bin/libc_test.c: {:?}", e),
        }

        // Embed MicroPython interpreter binary
        let micropython_bin = include_bytes!("../tools/micropython_min.bin");
        match crate::vfs::api::write_file_if_changed("/bin/python", micropython_bin) {
            Ok(_) => crate::println!(
                "[fs] Embedded /bin/python ({} bytes)",
                micropython_bin.len()
            ),
            Err(e) => crate::println!("[fs] Failed to embed /bin/python: {:?}", e),
        }
    }

    // 8b. Initialize user database (create default users if missing)
    crate::println!("[users] Initializing user database...");

    #[cfg(feature = "qemu_raspi5b")]
    return disk_mounted;
    #[cfg(not(feature = "qemu_raspi5b"))]
    false
}

/// GENET and WiFi interfaces and the protocol stack (not emulated in QEMU).
#[cfg(all(target_arch = "aarch64", not(feature = "qemu_raspi5b")))]
#[inline(never)]
fn init_network() {
    crate::println!("[iface] Registering network interfaces...");
    unsafe { crate::net::iface::init() };
    crate::println!("[net] Initializing network stack...");
    unsafe { crate::net::init() };
}

/// SD card, its partitions and the persistent /etc (not emulated in QEMU).
#[cfg(all(target_arch = "aarch64", not(feature = "qemu_raspi5b")))]
#[inline(never)]
fn init_emmc() {
    crate::println!("[emmc] Initializing eMMC2 controller...");
    unsafe {
        if let Err(e) = crate::drivers::emmc::init() {
            crate::println!("[emmc] eMMC init failed: {:?}", e);
        } else {
            crate::println!("[emmc] eMMC2 controller ready");
            if let Err(e) = crate::fs::block_dev::register_partitions(0) {
                crate::println!("[emmc] partition scan failed: {:?}", e);
            }
        }
    }

    // 18. Persistent /sd is mounted during early boot via vfs::api + boot_disk.
}

/// Kernel initialization entry point — called by the binary
/// This is the real kernel initialization for AArch64
#[cfg(target_arch = "aarch64")]
pub fn kernel_main(dtb_ptr: *const u8) -> ! {
    // 1. UART + Console first
    unsafe {
        crate::drivers::uart::Uart10::init();
    }
    crate::console::init();
    crate::klog::init();

    crate::println!();
    crate::println!("╔══════════════════════════════════════╗");
    crate::println!("║  LobsterOS v0.2.0                   ║");
    crate::println!("║  Bare-metal Rust on BCM2712         ║");
    crate::println!("║  Quad-core Cortex-A76 @ 2.4 GHz    ║");
    crate::println!("║  For Raspberry Pi 5 (1-16GB)        ║");
    crate::println!("╚══════════════════════════════════════╝");
    crate::println!();

    let el = crate::arch::cpu::current_el();
    crate::println!("[boot] Current EL: EL{}", el);
    crate::println!("[boot] DTB pointer: {:#018x}", dtb_ptr as u64);
    crate::println!(
        "[boot] Stack pointer: {:#018x}",
        crate::arch::cpu::read_sp()
    );

    // 2b. Parse DTB early for memory detection (16GB Pi 5 variant support)
    crate::println!("[dtb] Parsing device tree (early)...");
    // Firmware hands over a physical address.
    let dtb = crate::memory::phys_to_virt(PhysAddr::new(dtb_ptr as u64));
    crate::dtb::parse(dtb.0);
    let _ = crate::dtb::with_fdt(|fdt| {
        crate::platform::init_from_fdt(fdt);
        let b = crate::platform::board();
        crate::println!(
            "[platform] kind={:?} uart={:#x} gicd={:#x} cpus={} mem={}MB virtio={} fw_cfg={}",
            b.kind,
            b.uart_base,
            b.gicd_base,
            b.cpu_count,
            b.memory_size / (1024 * 1024),
            b.has_virtio_mmio,
            b.has_fw_cfg
        );
    });

    // 3. GIC
    crate::println!("[gic] Initializing GIC-400...");
    unsafe {
        crate::arch::gic::Gic::init();
    }
    crate::println!("[gic] GIC-400 distributor + CPU interface enabled");

    // 4. Timer
    crate::println!("[timer] Initializing system timer...");
    unsafe {
        crate::arch::timer::Timer::init();
    }

    // 5. IRQs stay disabled until MMU + virtual address setup is complete.
    // Enabling IRQs before MMU would cause a Data Abort if a timer interrupt
    // fires after the MMU is enabled but before device addresses are remapped.

    init_memory(dtb.0);

    // The GIC and timer are set up again now that the final tables are live.
    crate::println!("[gic] Re-initializing GIC-400...");
    unsafe {
        crate::arch::gic::Gic::init();
    }
    crate::println!("[gic] GIC-400 distributor + CPU interface enabled");

    // 5. Timer
    crate::println!("[timer] Initializing system timer...");
    unsafe {
        crate::arch::timer::Timer::init();
    }

    // 6. IRQs stay masked during early boot (MMU init, heap init, drivers).
    // The timer is already armed; enabling IRQs here made the 1ms tick fire
    // mid-MMU-setup and corrupt bring-up. IRQs are unmasked after the
    // scheduler is enabled, just before the main loop.
    crate::println!("[boot] IRQs masked during early boot init");

    test_allocators();

    init_display();

    #[cfg(feature = "qemu_raspi5b")]
    let disk_mounted = init_filesystem();
    #[cfg(not(feature = "qemu_raspi5b"))]
    init_filesystem();

    crate::users::init();
    crate::println!("[users] User database initialized");
    crate::display::splash::update_progress(3, "Users initialized");

    // 8c. Check for first-run setup
    crate::apps::setup_wizard::init();

    // 9. DTB already parsed early (step 2b), no need to re-parse

    // 10. Start scheduler and services
    crate::println!("[sched] Starting scheduler...");
    crate::sched::init();

    // 11. Initialize SMP (bring up secondary cores)
    crate::println!("[smp] Starting secondary cores...");
    crate::smp::init_core0();
    crate::smp::boot_secondary_cores();
    crate::display::splash::update_progress(4, "SMP initialized");

    // 12. Initialize SDIO bus (for WiFi) - skip on QEMU
    #[cfg(not(feature = "qemu_raspi5b"))]
    {
        crate::println!("[sdio] Initializing SDIO2 controller...");
        unsafe {
            if let Err(e) = crate::drivers::sdio::init() {
                crate::println!("[sdio] SDIO init failed: {:?}", e);
            } else {
                crate::println!("[sdio] SDIO2 controller ready");
            }
        }

        // 13. Initialize WiFi driver
        crate::println!("[wifi] Initializing WiFi driver...");
        unsafe {
            if let Err(e) = crate::drivers::wifi::init() {
                crate::println!("[wifi] WiFi init failed: {:?}", e);
            } else {
                crate::println!("[wifi] WiFi driver ready");
            }
        }

        // 14. Initialize network interface table
        crate::println!("[iface] Registering network interfaces...");
        unsafe { crate::net::iface::init() };

        // 15. Auto-connect to saved WiFi networks
        crate::println!("[wifi] Attempting auto-connect to saved networks...");
        if let Err(e) = crate::drivers::wifi::auto_connect() {
            crate::println!("[wifi] Auto-connect failed: {:?}", e);
        } else {
            crate::println!("[wifi] Auto-connect successful!");
        }
    }

    #[cfg(feature = "qemu_raspi5b")]
    {
        crate::println!("[net] QEMU mode: skipping WiFi/SDIO initialization");
    }

    #[cfg(not(feature = "qemu_raspi5b"))]
    init_network();
    #[cfg(feature = "qemu_raspi5b")]
    {
        crate::println!("[net] QEMU mode: skipping network stack (no GENET/WiFi)");
    }

    #[cfg(not(feature = "qemu_raspi5b"))]
    init_emmc();
    #[cfg(feature = "qemu_raspi5b")]
    {
        // The disk itself was mounted right after vfs::init() (step 8).
        if disk_mounted {
            crate::wm::notifications::success("Storage", "Persistent disk mounted at /sd");
            // Restore persisted desktop preferences.
            crate::apps::settings::store::load_at_boot();
        }
    }

    // Home directory: ensure /home/user (on disk via the prefix map), seed welcome.txt,
    // and start the shell there.
    crate::vfs::api::bootstrap_home();
    crate::shell::set_cwd(&crate::users::home_path());

    // 19. Initialize package manager repositories from /etc/pkg/repos.conf
    crate::println!("[pkg] Loading repository configuration...");
    {
        let mut repo_mgr = crate::pkg::repo::RepositoryManager::new();
        if let Err(e) = repo_mgr.load_config() {
            crate::println!("[pkg] Failed to load repo config: {:?}", e);
        }
        // First boot: add the default repository; older installs get its
        // signing key (the config before O4.6 had none).
        if repo_mgr.ensure_default_repo() {
            let _ = repo_mgr.save_config();
            crate::println!("[pkg] Default repository configured");
        }
    }

    // 20. Initialize USB — XHCI hangs on QEMU raspi5b (register access at wrong base addr).
    // Instead, rely on the custom lobster-input MMIO device for mouse/keyboard input.
    #[cfg(feature = "qemu_raspi5b")]
    {
        crate::println!("[usb] QEMU mode: skipping XHCI (using lobster-input MMIO device)");
        crate::display::splash::update_progress(5, "Input ready");

        // Initialize QEMU MMIO input device (custom lobster-input device at 0x7d008000)
        crate::println!("[qemu-input] Initializing MMIO input device...");
        crate::drivers::qemu_input::init();

        // Initialize LobsterOS network device (custom lobster-net device at 0x7d009000)
        crate::println!("[lobster-net] Initializing MMIO network device...");
        unsafe { crate::drivers::lobster_net::init() };
    }
    #[cfg(all(feature = "qemu", not(feature = "qemu_raspi5b")))]
    {
        crate::println!("[usb] QEMU mode: skipping USB (no XHCI)");
    }

    // 14. Initialize window manager
    crate::println!("[wm] Initializing window manager...");
    crate::wm::init();
    crate::display::splash::update_progress(6, "Window manager ready");

    // 15. Initialize core apps
    crate::println!("[apps] Initializing core applications...");
    crate::apps::init();
    crate::display::splash::update_progress(7, "Apps initialized");

    // C5: multi-user greeter. With only the default account the boot goes
    // straight to the desktop; with more than one login user, block on a
    // login card first (the choice sets the session's home).
    #[cfg(feature = "qemu_raspi5b")]
    if crate::wm::greeter::needed() {
        crate::wm::greeter::run();
        crate::wm::compositor::mark_full_redraw();
    }

    // Show first-run welcome window (once per install)
    #[cfg(feature = "qemu_raspi5b")]
    crate::apps::welcome::show_welcome_window();

    // 15a. Hardware-dependent subsystems — skip on QEMU (no PMU, audio, GPIO, BT, GPU)
    #[cfg(not(feature = "qemu_raspi5b"))]
    {
        crate::println!("[power] Initializing power management...");
        crate::drivers::power_mgmt::PowerManager::init();
        crate::drivers::power_mgmt::PowerManager::init_watchdog(30);

        crate::println!("[audio] Initializing audio mixer...");
        crate::drivers::audio_mixer::init();

        crate::println!("[gpio] Initializing userspace GPIO...");
        crate::drivers::gpio_user::init();

        crate::println!("[bt] Initializing Bluetooth...");
        crate::drivers::bluetooth::init();
        crate::drivers::bluetooth::gatt_init();
        crate::display::splash::update_progress(8, "Bluetooth + GATT ready");

        crate::drivers::gpu::init_multi_display();
        crate::display::splash::update_progress(9, "Display configured");
    }
    #[cfg(feature = "qemu_raspi5b")]
    {
        crate::println!("[hw] QEMU mode: skipping power/audio/GPIO/BT/GPU");
    }

    // 15b. Initialize system config and OS release
    #[cfg(feature = "qemu_raspi5b")]
    {
        crate::println!("[config] QEMU mode: skipping config load (using defaults)");
        let _sys_config = crate::config::SystemConfig::defaults();
        crate::config::write_os_release();
        crate::println!("[config] System configuration loaded (defaults)");
    }
    #[cfg(not(feature = "qemu_raspi5b"))]
    {
        crate::println!("[config] Loading system configuration...");
        let _sys_config = crate::config::SystemConfig::load_from_file();
        crate::config::write_os_release();
        crate::println!("[config] System configuration loaded");
    }

    // 15c. Start syslog daemon as kernel task
    crate::println!("[syslog] Starting syslog daemon...");
    crate::sched::create_kernel_task(crate::syslog::start, crate::sched::Priority::Low);
    crate::println!("[syslog] create_kernel_task done");

    // 15d. Initialize panic recovery (auto-reboot on crash)
    crate::println!("[panic] Enabling panic recovery...");
    crate::panic_recovery::init(true);
    crate::println!("[panic] panic_recovery::init done");

    // 16. Spawn shell on UART for serial console
    // On QEMU, preemptive context switching isn't fully working because the
    // eret-from-function approach corrupts the exception frame. Run the shell
    // cooperatively instead: init serial input, then poll from the main loop.
    crate::println!("[boot] Initializing UART shell (cooperative)...");
    unsafe { crate::drivers::serial_input::init() };
    crate::shell::print_banner();
    crate::println!("[boot] Shell banner printed");

    // Print initial shell prompt so the user sees it immediately
    crate::shell::print_initial_prompt();

    // Enable preemptive scheduling (used for timer-driven tasks on real hardware)
    crate::sched::enable();
    crate::println!("[boot] Scheduler enabled");

    // Session restore: open apps listed in /sd/etc/boot_open (one per line).
    // Enables "reopen on boot" for the desktop's everyday windows.
    if let Ok(data) = crate::vfs::api::read_file("/sd/etc/boot_open") {
        if let Ok(text) = core::str::from_utf8(&data) {
            for line in text.lines() {
                let cmd = line.trim();
                if cmd.is_empty() {
                    continue;
                }
                crate::println!("[boot] session restore: {}", cmd);
                if let Some(rest) = cmd.strip_prefix("image ") {
                    #[cfg(feature = "qemu_raspi5b")]
                    let _ = crate::apps::image_viewer::open_image(rest.trim());
                    #[cfg(not(feature = "qemu_raspi5b"))]
                    let _ = rest;
                } else {
                    let _ = crate::wm::start_menu::launch_by_name(cmd);
                }
            }
        }
    }

    // Boot is complete. On real hardware, enable hardware timer ticks now.
    // On QEMU raspi5b, hardware tick delivery hits a PSTATE.IL-class UNDEF at
    // IRQ-vector handler entry (under investigation) — the cooperative main
    // loop below drives on_timer_tick via system_time_us polling instead, so
    // hardware ticks stay masked there until the issue is fixed.
    #[cfg(not(feature = "qemu_raspi5b"))]
    {
        unsafe {
            crate::arch::timer::Timer::enable_irq_source();
        }
        crate::println!("[boot] Timer IRQ source enabled (hardware ticks)");
    }
    #[cfg(feature = "qemu_raspi5b")]
    {
        // S3: preemptive ticking via the architectural EL1 physical timer
        // (the only timer QEMU raspi5b implements; bcm2712 wires CNTP to
        // GIC PPI 29). First tick delayed 500ms so it lands in the idle
        // main loop, not mid-boot. The frame-backed exception path makes
        // EL0-taken ticks safe (the old live-register eret raced nested
        // exceptions AND the coop-exit wrote past its frame via a u64
        // element-offset bug — fixed).
        unsafe {
            crate::arch::gic::Gic::enable_ppi(29);
            crate::arch::gic::Gic::set_priority(29, 0x00);
            crate::arch::gic::Gic::set_config(29, 0b10);
            crate::arch::gic::Gic::set_priority_mask(0xFF);
            crate::arch::timer::Timer::enable_arch_timer(500);
        }
        crate::sched::set_preempt(true);
        crate::println!("[boot] QEMU build: PREEMPTIVE ticks via arch timer (PPI 29, 10ms)");
    }

    // Boot init is complete — safe to take interrupts now.
    crate::println!("[boot] Enabling IRQs...");
    crate::arch::cpu::enable_irqs();
    crate::println!("[boot] IRQs enabled");

    // 17. Run kernel main loop — drive WM and scheduler
    crate::println!("[boot] LobsterOS v0.2.0 initialization complete!");
    crate::println!("[boot] Entering main loop (WM tick + WFE)...");

    // Final splash progress — boot is done
    crate::display::splash::update_progress(10, "Boot complete");

    let mut watchdog_counter: u64 = 0;
    #[cfg(feature = "qemu_raspi5b")]
    let mut last_timer_tick: u64 = crate::arch::timer::Timer::system_time_us();
    #[cfg(not(feature = "qemu_raspi5b"))]
    let _unused_tick_guard: () = ();
    loop {
        // Drive window manager (runs every iteration on QEMU)
        let loop_start_us = crate::arch::timer::Timer::system_time_us();
        crate::wm::tick();
        crate::sched::preempt::note_main_loop_iteration(crate::arch::ArchTimer::uptime_ms());

        // Drive splash screen (handles transition to desktop)
        crate::display::splash::tick();

        // S2: run one slice of a ready background EL0 task (if any). The
        // slice ends at the task's next SYS_SLEEP — control returns here
        // so the shell and desktop stay fully responsive.
        crate::sched::run_bg_slices();
        // S6: periodically reap zombie tasks (frees stacks + windows).
        static REAP_TICK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
        if REAP_TICK
            .fetch_add(1, core::sync::atomic::Ordering::Relaxed)
            .is_multiple_of(64)
        {
            crate::sched::reap_zombies();
        }
        // S3: slice returns leave IRQs hard-masked (the cooperative-exit
        // eret window must be atomic vs the arch timer). Re-enable here
        // each main-loop iteration if preemption is on.
        #[cfg(feature = "qemu_raspi5b")]
        crate::sched::reenable_preempt_irqs();

        // Poll shell for input (cooperative scheduling on QEMU)
        crate::shell::poll();

        // Cooperative timer tick for QEMU (timer interrupts may not fire)
        #[cfg(feature = "qemu_raspi5b")]
        {
            let now = crate::arch::timer::Timer::system_time_us();
            if now.saturating_sub(last_timer_tick) >= 1000 {
                // 1ms tick
                last_timer_tick = now;
                crate::sched::on_timer_tick();
                // Also drive SMP per-core timer accounting
                let core_id = crate::smp::current_core_id() as usize;
                crate::smp::runqueue::on_core_timer_tick(core_id);
                // In cooperative mode, just request a schedule.
                // The actual context switch happens in the timer IRQ handler
                // or after a syscall returns. Do NOT call schedule() here
                // — it does eret (noreturn) and never returns to this loop.
                crate::sched::request_schedule();
            }
        }

        // Pet the watchdog every ~100 iterations (prevents hangs)
        watchdog_counter += 1;
        if watchdog_counter >= 100 {
            #[cfg(not(feature = "qemu_raspi5b"))]
            crate::drivers::power_mgmt::PowerManager::pet_watchdog();
            watchdog_counter = 0;
        }

        let work_end_us = crate::arch::timer::Timer::system_time_us();
        crate::wm::frame_probe::record(loop_start_us, work_end_us);

        // Wait for interrupt
        #[cfg(not(feature = "qemu_raspi5b"))]
        crate::arch::cpu::wfe();
        #[cfg(feature = "qemu_raspi5b")]
        {
            // Frame limiter: hold ~33ms between WM ticks (~30fps) — but WAIT for
            // the arch-timer tick (WFE) instead of busy-spinning. The 10ms PPI 29
            // ticks wake the core, so the host CPU no longer burns a full core
            // in the idle loop (audit Q1f/Q2).
            const FRAME_INTERVAL_US: u64 = 33_000;
            let frame_start_us = crate::arch::timer::Timer::system_time_us();
            let mut now_us = frame_start_us;
            while now_us.saturating_sub(frame_start_us) < FRAME_INTERVAL_US {
                // WFI (not WFE): IRQ wake is what we need, and TCG yields the vCPU
                crate::arch::cpu::wfi();
                now_us = crate::arch::timer::Timer::system_time_us();
            }
        }
    }
}

// Unit tests for core functionality
#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn test_physaddr_virtaddr_basic() {
        let pa = PhysAddr::new(0x1000);
        let va = VirtAddr::new(0x2000);
        assert_eq!(pa.as_u64(), 0x1000);
        assert_eq!(va.as_u64(), 0x2000);
    }

    #[test]
    fn test_page_size_constant() {
        assert_eq!(PAGE_SIZE, 4096);
    }

    #[test]
    fn test_spinlock_basic() {
        let lock = Spinlock::new(42);
        let mut guard = lock.lock();
        assert_eq!(*guard, 42);
        *guard = 100;
        drop(guard);
        assert_eq!(*lock.lock(), 100);
    }
}

/// SHA-1 and HMAC-SHA1 tests (from wifi driver)
#[cfg(all(test, feature = "std", target_arch = "aarch64"))]
mod crypto_tests {
    use crate::drivers::wifi::sha1::{hmac_sha1, sha1_hash};

    #[test]
    fn test_sha1_empty() {
        let hash = sha1_hash(b"");
        assert_eq!(
            hash,
            [
                0xda, 0x39, 0xa3, 0xee, 0x5e, 0x6b, 0x4b, 0x0d, 0x32, 0x55, 0xbf, 0xef, 0x95, 0x60,
                0x18, 0x90, 0xaf, 0xd8, 0x07, 0x09
            ]
        );
    }

    #[test]
    fn test_sha1_abc() {
        let hash = sha1_hash(b"abc");
        assert_eq!(
            hash,
            [
                0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e, 0x25, 0x71, 0x78, 0x50,
                0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d
            ]
        );
    }

    #[test]
    fn test_hmac_sha1_basic() {
        let key = b"key";
        let data = b"data";
        let mac = hmac_sha1(key, data);
        assert_eq!(mac.len(), 20);
    }

    #[test]
    fn test_hmac_sha1_rfc2202() {
        let key = [0x0b; 20];
        let data = b"Hi There";
        let mac = hmac_sha1(&key, data);
        assert_eq!(
            mac,
            [
                0xb6, 0x17, 0x31, 0x86, 0x55, 0x05, 0x72, 0x64, 0xe2, 0x8b, 0xc0, 0xb6, 0xfb, 0x37,
                0x8c, 0x8e, 0xf1, 0x46, 0xbe, 0x00
            ]
        );
    }
}

/// Memory allocator tests
#[cfg(all(test, feature = "std"))]
mod alloc_tests {
    use alloc::collections::BTreeMap;
    use alloc::string::String;
    use alloc::vec::Vec;

    #[test]
    fn test_vec_operations() {
        let mut v = Vec::new();
        v.push(1);
        v.push(2);
        v.push(3);
        assert_eq!(v.len(), 3);
        assert_eq!(v.pop(), Some(3));
        assert_eq!(v.len(), 2);
    }

    #[test]
    fn test_string_operations() {
        let mut s = String::from("hello");
        s.push_str(" world");
        assert_eq!(s, "hello world");
    }

    #[test]
    fn test_btreemap_operations() {
        let mut m = BTreeMap::new();
        m.insert("a", 1);
        m.insert("b", 2);
        assert_eq!(m.get("a"), Some(&1));
        assert_eq!(m.len(), 2);
    }
}

/// Network stack tests (using core net types)
#[cfg(all(test, feature = "std"))]
mod net_tests {
    use core::net::Ipv4Addr;

    #[test]
    fn test_ipv4_addr_parsing() {
        let addr: Ipv4Addr = "192.168.1.1".parse().unwrap();
        assert_eq!(addr.octets(), [192, 168, 1, 1]);
    }
}

/// Integration test helpers for QEMU
#[cfg(all(test, feature = "qemu"))]
mod qemu_integration_tests {
    use crate::arch::cpu::delay_us;

    #[test]
    fn test_cpu_delay() {
        delay_us(100);
    }
}
