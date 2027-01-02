//! The kernel's translation tables (TTBR1) after boot.
//!
//! `boot.S` turns the MMU and caches on with small static tables and jumps to
//! the linked address. [`init`] replaces those tables with the final ones: a
//! linear map of RAM with per-section permissions and the device window. It
//! also leaves TTBR0 on an empty root, so nothing is mapped in the low half
//! unless a process is loaded.

use super::devmap;
use super::kmap::{self, KernelLayout, PhysRange};
use super::paging::{self, TableMem, ENTRIES, OUT_MASK};
use super::{phys_to_virt, virt_to_phys, PhysAddr, VirtAddr, PAGE_SIZE, PHYS_MAP_OFFSET};
use crate::println;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Page table entry flags (lower attributes)
pub const PTE_VALID: u64 = 1 << 0;
pub const PTE_TABLE: u64 = 1 << 1; // Block (0) vs Table (1) at L1/L2
pub const PTE_PAGE: u64 = 1 << 1; // Page descriptor at L3
pub const PTE_ACCESS: u64 = 1 << 10; // AF (Access Flag)
pub const PTE_NG: u64 = 1 << 11; // nG (non-Global)
pub const PTE_AP_EL0_RW: u64 = 1 << 6; // AP[1]=1 → EL0+EL1 read/write
pub const PTE_UXN: u64 = kmap::UXN; // Unprivileged Execute Never
pub const PTE_PXN: u64 = kmap::PXN; // Privileged Execute Never
pub const PTE_DBM: u64 = 1 << 51; // Dirty Bit Modifier (hardware update)

/// Shareability attributes
pub const PTE_OSH: u64 = 2 << 8; // Outer Shareable
pub const PTE_ISH: u64 = 3 << 8; // Inner Shareable

/// Memory attributes index (MAIR_EL1, set in `boot.S`)
pub const MT_NORMAL: u64 = 0 << 2; // Attr0: Normal WB RW-Alloc
pub const MT_DEVICE: u64 = 1 << 2; // Attr1: Device-nGnRnE
pub const MT_NORMAL_NC: u64 = 2 << 2; // Attr2: Normal Non-Cacheable

/// Kernel read/write data, never executable.
pub const PTE_KERNEL_DATA: u64 = kmap::KERNEL_DATA;
/// Kernel code, read-only.
pub const PTE_KERNEL_CODE: u64 = kmap::KERNEL_TEXT;
/// Device registers.
pub const PTE_DEVICE: u64 = kmap::KERNEL_DEVICE;

/// Page attributes for RAM the CPU and a device both touch with no cache
/// maintenance: Normal Non-cacheable, outer shareable.
const PTE_KERNEL_NONCACHEABLE: u64 =
    PTE_VALID | PTE_PAGE | PTE_ACCESS | PTE_OSH | MT_NORMAL_NC | PTE_PXN | PTE_UXN;

/// Kernel tables available. The linear map of 16 GiB, the image pages, the
/// device window and a full 256 MiB heap take under 200; the rest are for
/// 2 MiB blocks split by stack guard pages.
const MAX_KERNEL_TABLES: usize = 512;

/// Storage for page tables — must be page-aligned (4KB) for TTBR registers.
#[repr(C, align(4096))]
struct PageTableStorage([[u64; ENTRIES]; MAX_KERNEL_TABLES]);

static mut PAGE_TABLE_STORAGE: PageTableStorage =
    PageTableStorage([[0u64; ENTRIES]; MAX_KERNEL_TABLES]);
static TABLES_USED: AtomicUsize = AtomicUsize::new(0);

/// Physical address of the kernel root (TTBR1). `boot.S` reads it for the
/// secondary cores.
#[no_mangle]
static KERNEL_ROOT_PHYS: AtomicU64 = AtomicU64::new(0);
/// Physical address of the empty root TTBR0 holds when no process is loaded.
#[no_mangle]
static RESERVED_ROOT_PHYS: AtomicU64 = AtomicU64::new(0);

/// QEMU raspi5b VideoCore RAM (holds the framebuffer; outside the RAM the device tree reports).
#[cfg(feature = "qemu_raspi5b")]
pub(crate) use devmap::{VC_RAM_PHYS, VC_RAM_SIZE};
/// Kernel VA of the Device-memory mapping of [`VC_RAM_PHYS`].
#[cfg(feature = "qemu_raspi5b")]
pub(crate) const VC_RAM_VA: u64 = devmap::mmio(VC_RAM_PHYS);

/// The kernel's static table storage as [`TableMem`].
pub(crate) struct KernelPool;

/// Linear-map pointer to entry `idx` of the table at physical address `table`.
fn entry_ptr(table: u64, idx: usize) -> *mut u64 {
    // SAFETY: `idx < 512`, so the offset stays inside the table page.
    unsafe { (phys_to_virt(PhysAddr::new(table)).0 as *mut u64).add(idx) }
}

/// Physical address of a kernel object, which is always in the linear map.
fn phys_of<T>(object: *const T) -> u64 {
    virt_to_phys(VirtAddr::new(object as u64))
        .expect("[mmu] kernel object outside the linear map")
        .0
}

impl TableMem for KernelPool {
    fn entry(&self, table: u64, idx: usize) -> u64 {
        // SAFETY: `table` is a live table page of this kernel.
        unsafe { core::ptr::read_volatile(entry_ptr(table, idx)) }
    }

    fn set_entry(&mut self, table: u64, idx: usize, value: u64) {
        // SAFETY: as above; the kernel owns its tables.
        unsafe { core::ptr::write_volatile(entry_ptr(table, idx), value) }
    }

    fn alloc_table(&mut self) -> Option<u64> {
        let idx = TABLES_USED.fetch_add(1, Ordering::Relaxed);
        if idx < MAX_KERNEL_TABLES {
            // SAFETY: each index is handed out once; the storage starts zeroed.
            let table = unsafe { core::ptr::addr_of!(PAGE_TABLE_STORAGE.0[idx]) };
            return Some(phys_of(table));
        }
        // Static boot pool exhausted — allocate dynamically from buddy.
        let pa = super::buddy::alloc_zeroed(0, super::buddy::Zone::Normal)?;
        Some(pa.0)
    }

    /// Free dynamically allocated kernel page tables (static boot tables stay live).
    fn free_table(&mut self, table: u64) {
        // SAFETY: only taking the address bounds of static storage.
        let start = phys_of(unsafe { core::ptr::addr_of!(PAGE_TABLE_STORAGE.0[0]) });
        let end = start + (MAX_KERNEL_TABLES as u64) * PAGE_SIZE;
        if table < start || table >= end {
            super::buddy::free_frames(PhysAddr::new(table), 0);
        }
    }

    /// Break before make, in one instruction sequence with no other memory
    /// access, so it is safe even when the block holds the running stack.
    fn replace_live_entry(&mut self, table: u64, idx: usize, value: u64) {
        // SAFETY: the entry belongs to a kernel table, which lies in the image
        // and so is never inside the range being replaced (the image is mapped
        // by page from the start and never split).
        #[cfg(target_arch = "aarch64")]
        unsafe {
            core::arch::asm!(
                "mrs {daif}, DAIF",
                "msr DAIFSet, #0xF",
                "str xzr, [{entry}]",
                "dsb ishst",
                "tlbi vmalle1is",
                "dsb ish",
                "str {value}, [{entry}]",
                "dsb ishst",
                "isb",
                "msr DAIF, {daif}",
                daif = out(reg) _,
                entry = in(reg) entry_ptr(table, idx),
                value = in(reg) value,
                options(nostack),
            );
        }
        #[cfg(not(target_arch = "aarch64"))]
        self.set_entry(table, idx, value);
    }
}

extern "C" {
    static __text_start: u8;
    static __text_end: u8;
    static __rodata_start: u8;
    static __rodata_end: u8;
    static __stack_start: u8;
    static __stack_end: u8;
    static __emergency_start: u8;
    static __emergency_end: u8;
    static __reserved_root: u8;
    /// `boot.S`: switch TTBR1. Only callable through its physical address.
    fn __replace_ttbr1(root: u64, empty: u64);
}

/// Physical range between two linker symbols.
fn image_range(start: *const u8, end: *const u8) -> PhysRange {
    PhysRange {
        start: phys_of(start),
        end: phys_of(end),
    }
}

/// Where the linker put the kernel.
fn kernel_layout() -> KernelLayout {
    // SAFETY: only the addresses of the linker symbols are taken.
    unsafe {
        let stacks = image_range(&__stack_start, &__stack_end);
        let stride = (stacks.end - stacks.start) / 4;
        let emergency = image_range(&__emergency_start, &__emergency_end);
        let emergency_stride = (emergency.end - emergency.start) / 4;
        KernelLayout {
            text: image_range(&__text_start, &__text_end),
            rodata: image_range(&__rodata_start, &__rodata_end),
            guards: core::array::from_fn(|i| {
                let core = i as u64 % 4;
                if i < 4 {
                    stacks.start + core * stride
                } else {
                    emergency.start + core * emergency_stride
                }
            }),
            image_end: stacks.end,
        }
    }
}

/// Build the final tables, switch to them and empty the low half.
///
/// # Safety
/// Call once, on core 0, with interrupts masked, while TTBR0 still holds the
/// boot identity map and TTBR1 the boot tables.
#[cfg(target_arch = "aarch64")]
pub unsafe fn init(ram: &[PhysRange]) {
    let layout = kernel_layout();
    let root = KernelPool.alloc_table().expect("[mmu] no kernel root");
    kmap::build(&mut KernelPool, root, &layout, ram, devmap::WINDOWS)
        .expect("[mmu] kernel tables do not fit");
    let empty = phys_of(core::ptr::addr_of!(__reserved_root));
    KERNEL_ROOT_PHYS.store(root, Ordering::Release);
    RESERVED_ROOT_PHYS.store(empty, Ordering::Release);
    crate::arch::cpu::dsb();
    crate::arch::cpu::isb();

    let replace: unsafe extern "C" fn(u64, u64) =
        core::mem::transmute(phys_of(__replace_ttbr1 as *const u8) as *const u8);
    replace(root, empty);
    // The identity map goes; its entries are global, so flush everything.
    core::arch::asm!("msr TTBR0_EL1, {0}", "isb", "tlbi vmalle1is", "dsb ish", "isb", in(reg) empty);

    crate::klog::enable_capture();
    println!("[mmu] TTBR1 {root:#x}: linear map at {PHYS_MAP_OFFSET:#x} of");
    for range in ram {
        println!("[mmu]   RAM {:#x}..{:#x}", range.start, range.end);
    }
    println!("[mmu] TTBR0 {empty:#x}: empty");
}

/// Host builds have no MMU.
#[cfg(not(target_arch = "aarch64"))]
pub unsafe fn init(_ram: &[PhysRange]) {}

/// Physical address of the empty TTBR0 root.
pub fn reserved_root_phys() -> u64 {
    RESERVED_ROOT_PHYS.load(Ordering::Acquire)
}

/// Physical address of the kernel root.
pub fn kernel_root_phys() -> u64 {
    KERNEL_ROOT_PHYS.load(Ordering::Acquire)
}

/// Drop the cached translation of the kernel page at `va`.
fn flush_page(va: u64) {
    crate::arch::cpu::dsb();
    #[cfg(target_arch = "aarch64")]
    // SAFETY: TLB maintenance only discards cached translations.
    unsafe {
        core::arch::asm!("tlbi vaae1is, {0}", in(reg) va >> 12)
    };
    crate::arch::cpu::dsb();
    crate::arch::cpu::isb();
}

static KERNEL_PT_LOCK: crate::memory::buddy::IrqSpinLock = crate::memory::buddy::IrqSpinLock::new();

/// Write the descriptor of one kernel page, splitting a block if needed.
/// Caller must hold `KERNEL_PT_LOCK`.
fn set_kernel_page_locked(va: u64, descriptor: u64) {
    if paging::set_page(&mut KernelPool, kernel_root_phys(), va, descriptor).is_none() {
        println!("[mmu] cannot map {va:#x}");
    }
    flush_page(va);
}

/// Software page table walk without acquiring `KERNEL_PT_LOCK`.
fn translate_locked(va: u64) -> Option<u64> {
    let (entry, level) = paging::lookup(&KernelPool, kernel_root_phys(), va)?;
    let offset_mask = paging::level_size(level) - 1;
    Some((entry & OUT_MASK & !offset_mask) | (va & offset_mask))
}

/// Map a page after MMU is enabled
pub unsafe fn map_page_virt(va: u64, pa: u64, flags: u64) {
    let irq = KERNEL_PT_LOCK.lock();
    set_kernel_page_locked(va, pa | flags);
    KERNEL_PT_LOCK.unlock(irq);
}

/// Unmap a page after MMU is enabled
pub unsafe fn unmap_page_virt(va: u64) {
    let irq = KERNEL_PT_LOCK.lock();
    if translate_locked(va).is_some() {
        set_kernel_page_locked(va, 0);
    }
    KERNEL_PT_LOCK.unlock(irq);
}

/// Change protection flags on a mapped page
pub unsafe fn protect_page_virt(va: u64, flags: u64) {
    let irq = KERNEL_PT_LOCK.lock();
    if let Some(pa) = translate_locked(va) {
        set_kernel_page_locked(va, (pa & OUT_MASK) | flags);
    }
    KERNEL_PT_LOCK.unlock(irq);
}

/// Software page table walk — translate VA → PA
pub unsafe fn translate(va: u64) -> Option<u64> {
    let irq = KERNEL_PT_LOCK.lock();
    let res = translate_locked(va);
    KERNEL_PT_LOCK.unlock(irq);
    res
}

/// Remap `[pa, pa + size)` of the linear map as Normal Non-cacheable.
///
/// Used for the scan-out framebuffer, which the display engine reads from
/// RAM continuously: cached CPU stores would never reach it. Existing cached
/// lines are flushed first so no dirty line is written back over new pixels.
///
/// # Safety
/// The MMU must be on and the range must be direct-mapped RAM no one else
/// relies on being cacheable.
pub unsafe fn remap_non_cacheable(pa: u64, size: u64) {
    let start = pa & !(PAGE_SIZE - 1);
    let end = (pa + size + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
    crate::memory::cache::clean_invalidate_dcache_range(
        (start + PHYS_MAP_OFFSET) as usize,
        (end - start) as usize,
    );
    let mut page = start;
    while page < end {
        map_page_virt(page + PHYS_MAP_OFFSET, page, PTE_KERNEL_NONCACHEABLE);
        page += PAGE_SIZE;
    }
}
