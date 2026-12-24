//! Per-process translation roots (ADR 0002, ADR 0003).
//!
//! A process root starts empty and holds only that process's pages: the kernel
//! runs from TTBR1. With no process loaded TTBR0 holds the empty reserved root.

use super::asid::{AsidTable, KERNEL_ASID};
use super::paging::{self, TableMem};
use crate::sync::spinlock::Spinlock;

/// Output-address mask of a descriptor.
const OUT_MASK: u64 = paging::OUT_MASK;
/// Bit position of the ASID inside TTBR0_EL1.
const ASID_SHIFT: u64 = 48;

/// ASID bindings of every live process root.
static ASIDS: Spinlock<AsidTable> = Spinlock::new(AsidTable::new());

/// Build a process root: an empty L0 table.
pub fn build_root<M: TableMem>(mem: &mut M) -> Option<u64> {
    mem.alloc_table()
}

/// [`TableMem`] over the kernel's direct map and frame allocator.
pub struct KernelTables;

impl TableMem for KernelTables {
    fn entry(&self, table: u64, idx: usize) -> u64 {
        // SAFETY: `table` is a live table page; `idx < 512` stays inside it.
        unsafe { core::ptr::read_volatile(table_ptr(table).add(idx)) }
    }

    fn set_entry(&mut self, table: u64, idx: usize, value: u64) {
        // SAFETY: as above; the kernel owns the page it writes.
        unsafe { core::ptr::write_volatile(table_ptr(table).add(idx), value) }
    }

    fn alloc_table(&mut self) -> Option<u64> {
        let frame = super::frame_alloc::allocate_frame()?;
        for i in 0..paging::ENTRIES {
            self.set_entry(frame.0, i, 0);
        }
        Some(frame.0)
    }

    fn free_table(&mut self, table: u64) {
        super::frame_alloc::deallocate_frame(super::PhysAddr::new(table));
    }
}

/// Direct-map pointer to the table at physical address `table`.
fn table_ptr(table: u64) -> *mut u64 {
    (super::PHYS_MAP_OFFSET + table) as *mut u64
}

/// Allocate a process root and publish the table writes.
pub fn new_user_root() -> Option<u64> {
    let root = build_root(&mut KernelTables)?;
    crate::arch::cpu::dsb();
    Some(root)
}

/// Free a process root and every user frame it maps.
pub fn free_user_root(root: u64) {
    if loaded_root() == root {
        activate_kernel();
    }
    let released = ASIDS.lock().release(root);
    if let Some(asid) = released {
        flush_asid(asid);
    }
    paging::free_tree(
        &mut KernelTables,
        root,
        &mut super::process_vmem::release_leaf,
    );
}

/// Invalidate every cached translation tagged with `asid`.
fn flush_asid(asid: u16) {
    let operand = (asid as u64) << ASID_SHIFT;
    // SAFETY: TLB maintenance by ASID only discards cached translations.
    unsafe {
        core::arch::asm!("tlbi aside1is, {v}", "dsb ish", "isb", v = in(reg) operand);
    }
}

/// Invalidate every cached translation (ASID rollover).
fn flush_all() {
    // SAFETY: TLB maintenance only discards cached translations.
    unsafe {
        core::arch::asm!("tlbi vmalle1is", "dsb ish", "isb");
    }
}

/// Switch TTBR0_EL1 to a user root under its own ASID. User descriptors
/// are non-global, so no TLB flush is needed unless the ASIDs rolled over.
pub fn activate_user(root: u64) {
    let binding = ASIDS.lock().bind(root);
    if binding.rolled_over {
        flush_all();
    }
    install(root, binding.asid);
}

/// Write TTBR0_EL1 after the table stores are visible.
fn install(root: u64, asid: u16) {
    let value = root | ((asid as u64) << ASID_SHIFT);
    crate::arch::cpu::dsb();
    // SAFETY: `root` is a live root and the kernel runs from TTBR1; the
    // barriers order the table stores before the switch and the switch before
    // later accesses.
    unsafe {
        core::arch::asm!("msr TTBR0_EL1, {v}", "isb", v = in(reg) value);
    }
}

/// ASID currently installed in TTBR0_EL1.
pub fn loaded_asid() -> u16 {
    let value: u64;
    // SAFETY: reading TTBR0_EL1 has no side effects.
    unsafe { core::arch::asm!("mrs {}, TTBR0_EL1", out(reg) value) };
    (value >> ASID_SHIFT) as u16
}

/// Table base currently installed in TTBR0_EL1 (ASID and CnP stripped).
pub fn loaded_root() -> u64 {
    let value: u64;
    // SAFETY: reading TTBR0_EL1 has no side effects.
    unsafe { core::arch::asm!("mrs {}, TTBR0_EL1", out(reg) value) };
    value & OUT_MASK
}

/// Unload the user half (kernel threads, teardown).
pub fn activate_kernel() {
    install(super::mmu::reserved_root_phys(), KERNEL_ASID);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::paging::model::Model;

    const LEAF: u64 = 0b11;

    #[test]
    fn a_new_process_root_is_empty() {
        let mut m = Model::new();
        let root = build_root(&mut m).unwrap();
        assert_eq!(m.tables.len(), 1);
        assert!(m.tables[&root].iter().all(|&e| e == 0));
    }

    #[test]
    fn freeing_a_used_root_returns_every_table() {
        let mut m = Model::new();
        let root = build_root(&mut m).unwrap();
        paging::set_page(&mut m, root, 0x40_0000, 0x9000 | LEAF).unwrap();
        paging::set_page(&mut m, root, 0x7FFF_FFFF_E000, 0xA000 | LEAF).unwrap();
        let mut leaves = Vec::new();
        paging::free_tree(&mut m, root, &mut |pte| leaves.push(pte & OUT_MASK));
        assert_eq!(leaves, vec![0x9000, 0xA000]);
        assert!(m.tables.is_empty());
    }

    #[test]
    fn no_root_when_no_table_can_be_had() {
        let mut m = Model::new();
        m.limit = 0;
        assert!(build_root(&mut m).is_none());
    }
}
