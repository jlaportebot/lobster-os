//! Flattened Device Tree (FDT) parser and boot-time metadata store.
//!
//! All parsing is delegated to the pure, bounds-checked [`fdt::Fdt`] parser.
//! Boot-time metadata is stored in atomics (no `static mut`).

pub mod fdt;

#[cfg(test)]
mod tests;

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

pub use fdt::{Fdt, FdtError, NodeView, PhysReg, RangeEntry, FDT_HEADER_SIZE, FDT_MAGIC};

use crate::println;

static SYSTEM_MEMORY_SIZE: AtomicU64 = AtomicU64::new(0);
static CPU_COUNT: AtomicU32 = AtomicU32::new(0);
static SYSTEM_SERIAL: AtomicU64 = AtomicU64::new(0);
static BOARD_REVISION: AtomicU32 = AtomicU32::new(0);
static DTB_PTR: AtomicU64 = AtomicU64::new(0);
static DTB_LEN: AtomicUsize = AtomicUsize::new(0);

/// Validate and parse the DTB at `dtb_ptr`, caching summary metadata and
/// returning the validated `Fdt` slice view on success.
pub fn parse(dtb_ptr: u64) {
    if dtb_ptr == 0 {
        println!("[dtb] WARNING: null DTB pointer");
        return;
    }
    // SAFETY: The bootloader passes a readable physical address for the FDT
    // header (at least 40 bytes). We only read `totalsize` before re-slicing.
    let header_bytes =
        unsafe { core::slice::from_raw_parts(dtb_ptr as *const u8, FDT_HEADER_SIZE) };
    let magic = u32::from_be_bytes([
        header_bytes[0],
        header_bytes[1],
        header_bytes[2],
        header_bytes[3],
    ]);
    if magic != FDT_MAGIC {
        panic!("Invalid DTB magic number: {:#010x}", magic);
    }
    let totalsize = u32::from_be_bytes([
        header_bytes[4],
        header_bytes[5],
        header_bytes[6],
        header_bytes[7],
    ]) as usize;
    if totalsize < FDT_HEADER_SIZE {
        panic!("Invalid DTB totalsize: {}", totalsize);
    }
    // SAFETY: `totalsize` comes from the validated FDT header at `dtb_ptr`.
    let blob = unsafe { core::slice::from_raw_parts(dtb_ptr as *const u8, totalsize) };
    let fdt = match Fdt::parse(blob) {
        Ok(f) => f,
        Err(err) => panic!("Invalid DTB structure: {:?}", err),
    };
    DTB_PTR.store(dtb_ptr, Ordering::Release);
    DTB_LEN.store(totalsize, Ordering::Release);
    record_summary(&fdt);
}

fn record_summary(fdt: &Fdt<'_>) {
    let mem = fdt.total_memory_size();
    let cpus = fdt.cpu_count();
    let serial = fdt.serial_number().unwrap_or(0);
    let rev = fdt.board_revision().unwrap_or(0);
    SYSTEM_MEMORY_SIZE.store(mem, Ordering::Release);
    CPU_COUNT.store(cpus, Ordering::Release);
    SYSTEM_SERIAL.store(serial, Ordering::Release);
    BOARD_REVISION.store(rev, Ordering::Release);

    println!("[dtb] Total size: {} bytes", fdt.totalsize());
    if mem > 0 {
        println!(
            "[dtb] Detected memory: {} MB ({} GB)",
            mem / (1024 * 1024),
            mem / (1024 * 1024 * 1024)
        );
    } else {
        println!("[dtb] WARNING: Could not detect memory size from DTB");
    }
    if cpus > 0 {
        println!("[dtb] Detected {} CPU cores", cpus);
    }
}

/// Access the validated boot DTB as a pure [`Fdt`] view, if parsed.
pub fn with_fdt<R, F: FnOnce(&Fdt<'_>) -> R>(f: F) -> Option<R> {
    let ptr = DTB_PTR.load(Ordering::Acquire);
    let len = DTB_LEN.load(Ordering::Acquire);
    if ptr == 0 || len < FDT_HEADER_SIZE {
        return None;
    }
    // SAFETY: `DTB_PTR` and `DTB_LEN` were stored only after `Fdt::parse`
    // succeeded on this exact memory region, which remains mapped read-only.
    let bytes = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
    let parsed = Fdt::parse(bytes).ok()?;
    Some(f(&parsed))
}

/// Get the detected memory size (0 if not yet parsed).
#[must_use]
pub fn get_memory_size() -> u64 {
    SYSTEM_MEMORY_SIZE.load(Ordering::Acquire)
}

/// Get the detected CPU count (0 if not yet parsed).
#[must_use]
pub fn get_cpu_count() -> u32 {
    CPU_COUNT.load(Ordering::Acquire)
}

/// Get the board serial number (0 if absent or not yet parsed).
#[must_use]
pub fn get_serial() -> u64 {
    SYSTEM_SERIAL.load(Ordering::Acquire)
}

/// Get the board revision (0 if absent or not yet parsed).
#[must_use]
pub fn get_board_revision() -> u32 {
    BOARD_REVISION.load(Ordering::Acquire)
}
