//! 4-level AArch64 TTBR0 user page table helpers, batched TLB invalidation,
//! and `CTR_EL0`-aware instruction cache maintenance.

pub use crate::mm::vma::{VmaProt, PAGE_MASK, PAGE_SIZE};
use alloc::vec::Vec;

/// Descriptor valid bit.
pub const PTE_VALID: u64 = 1 << 0;
/// Descriptor table (L0..L2) or page (L3) bit.
pub const PTE_TABLE_OR_PAGE: u64 = 1 << 1;
/// Access flag (AF).
pub const PTE_AF: u64 = 1 << 10;
/// Shareability: Inner Shareable (bits [9:8] = 0b11).
pub const PTE_SH_INNER: u64 = 0b11 << 8;
/// Not Global bit (nG = 1 for user ASID-tagged mappings).
pub const PTE_NG: u64 = 1 << 11;
/// Privileged Execute-Never (PXN).
pub const PTE_PXN: u64 = 1 << 53;
/// Unprivileged Execute-Never (UXN).
pub const PTE_UXN: u64 = 1 << 54;
/// Software bit: Copy-On-Write mapping.
pub const PTE_SW_COW: u64 = 1 << 55;
/// Software bit: shared zero page mapping.
pub const PTE_SW_ZERO: u64 = 1 << 56;
/// MAIR attribute index for normal write-back cacheable memory (Attr0, matches `mmu::MT_NORMAL`).
pub const PTE_ATTR_NORMAL: u64 = 0 << 2;
/// AP[2:1] = 0b01: EL0 RW, EL1 RW.
pub const PTE_AP_USER_RW: u64 = 0b01 << 6;
/// AP[2:1] = 0b11: EL0 RO, EL1 RO.
pub const PTE_AP_USER_RO: u64 = 0b11 << 6;
/// Mask for the physical address field (bits [47:12]).
pub const PTE_ADDR_MASK: u64 = 0x0000_FFFF_FFFF_F000;
/// Threshold above which a `TlbBatch` upgrades to a full ASID flush.
pub const TLB_FULL_ASID_THRESHOLD: usize = 64;

/// Decoded flags of a leaf L3 page-table entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PteFlags {
    pub read: bool,
    pub write: bool,
    pub exec: bool,
    pub cow: bool,
    pub zero: bool,
}

impl PteFlags {
    /// Convert a [`VmaProt`] into leaf PTE flags.
    pub const fn from_prot(prot: VmaProt, cow: bool, zero: bool) -> Self {
        Self {
            read: prot.is_read(),
            write: prot.is_write() && !cow && !zero,
            exec: prot.is_exec(),
            cow,
            zero,
        }
    }
}

/// Extract L0, L1, L2, L3 indices (9 bits each) for a 48-bit virtual address.
#[inline]
pub const fn va_indices(va: u64) -> [usize; 4] {
    [
        ((va >> 39) & 0x1FF) as usize,
        ((va >> 30) & 0x1FF) as usize,
        ((va >> 21) & 0x1FF) as usize,
        ((va >> 12) & 0x1FF) as usize,
    ]
}

/// Encode an L3 leaf page-table entry for `phys` with `flags`.
pub const fn encode_leaf_pte(phys: u64, flags: PteFlags) -> u64 {
    if !flags.read && !flags.write && !flags.exec {
        return 0;
    }
    let mut pte = (phys & PTE_ADDR_MASK)
        | PTE_VALID
        | PTE_TABLE_OR_PAGE
        | PTE_ATTR_NORMAL
        | PTE_SH_INNER
        | PTE_AF
        | PTE_NG
        | PTE_PXN;
    if flags.write {
        pte |= PTE_AP_USER_RW;
    } else {
        pte |= PTE_AP_USER_RO;
    }
    if !flags.exec {
        pte |= PTE_UXN;
    }
    if flags.cow {
        pte |= PTE_SW_COW;
    }
    if flags.zero {
        pte |= PTE_SW_ZERO;
    }
    pte
}

/// Decode a valid L3 leaf PTE into `(phys_addr, PteFlags)`.
pub const fn decode_leaf_pte(pte: u64) -> Option<(u64, PteFlags)> {
    if (pte & PTE_VALID) == 0 || (pte & PTE_TABLE_OR_PAGE) == 0 {
        return None;
    }
    let phys = pte & PTE_ADDR_MASK;
    let ap = (pte >> 6) & 0b11;
    let write = ap == 0b01;
    let exec = (pte & PTE_UXN) == 0;
    let cow = (pte & PTE_SW_COW) != 0;
    let zero = (pte & PTE_SW_ZERO) != 0;
    Some((
        phys,
        PteFlags {
            read: true,
            write,
            exec,
            cow,
            zero,
        },
    ))
}

/// Batched TLB invalidation collector for a single address space.
#[derive(Default)]
pub struct TlbBatch {
    addrs: Vec<u64>,
    full_asid: bool,
    deferred_free: Vec<u64>,
}

impl TlbBatch {
    pub const fn new() -> Self {
        Self {
            addrs: Vec::new(),
            full_asid: false,
            deferred_free: Vec::new(),
        }
    }

    /// Record a page VA whose mapping changed.
    pub fn add_page(&mut self, va: u64) {
        if self.full_asid {
            return;
        }
        if self.addrs.len() >= TLB_FULL_ASID_THRESHOLD {
            self.addrs.clear();
            self.full_asid = true;
            return;
        }
        self.addrs.push(va & !PAGE_MASK);
    }

    /// Queue a physical frame address to be freed only after TLB shootdown.
    pub fn defer_free_phys(&mut self, phys: u64) {
        self.deferred_free.push(phys & !PAGE_MASK);
    }

    /// Force a full ASID invalidation.
    pub fn mark_full_asid(&mut self) {
        self.addrs.clear();
        self.full_asid = true;
    }

    pub fn is_full_asid(&self) -> bool {
        self.full_asid
    }

    pub fn addrs(&self) -> &[u64] {
        &self.addrs
    }

    pub fn take_deferred_free(&mut self) -> Vec<u64> {
        core::mem::take(&mut self.deferred_free)
    }

    /// Issue inner-shareable TLB invalidations for this batch.
    pub fn flush(&mut self, asid: u16) {
        flush_tlb_entries(asid, self.full_asid, &self.addrs);
        self.addrs.clear();
        self.full_asid = false;
    }
}

#[cfg(target_arch = "aarch64")]
fn flush_tlb_entries(asid: u16, full_asid: bool, addrs: &[u64]) {
    if !full_asid && addrs.is_empty() {
        return;
    }
    let asid_bits = (asid as u64) << 48;
    // SAFETY: DSB/TLBI/ISB only affect TLB coherency for the given ASID.
    unsafe {
        core::arch::asm!("dsb ishst", options(nostack, preserves_flags));
        if full_asid {
            core::arch::asm!("tlbi aside1is, {x}", x = in(reg) asid_bits, options(nostack, preserves_flags));
        } else {
            for &va in addrs {
                let operand = asid_bits | ((va >> 12) & 0x0000_0FFF_FFFF_FFFF);
                core::arch::asm!("tlbi vae1is, {x}", x = in(reg) operand, options(nostack, preserves_flags));
            }
        }
        core::arch::asm!("dsb ish", "isb", options(nostack, preserves_flags));
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn flush_tlb_entries(_asid: u16, _full_asid: bool, _addrs: &[u64]) {}

/// Perform `CTR_EL0`-aware D-cache clean to PoU and I-cache invalidation
/// for one 4 KiB executable page at kernel virtual address `kvirt`.
#[cfg(target_arch = "aarch64")]
pub fn sync_icache_page(kvirt: u64) {
    let ctr: u64;
    // SAFETY: CTR_EL0 is a read-only EL1/EL0 identification register.
    unsafe {
        core::arch::asm!("mrs {ctr}, ctr_el0", ctr = out(reg) ctr, options(nostack, preserves_flags));
    }
    let dline = 4u64 << ((ctr >> 16) & 0xF);
    let iline = 4u64 << (ctr & 0xF);
    let start = kvirt & !PAGE_MASK;
    let end = start + PAGE_SIZE;

    let mut addr = start;
    while addr < end {
        // SAFETY: `kvirt` points to a valid mapped 4 KiB RAM page.
        unsafe {
            core::arch::asm!("dc cvau, {a}", a = in(reg) addr, options(nostack, preserves_flags));
        }
        addr += dline;
    }
    // SAFETY: Barrier orders D-cache clean before I-cache invalidation.
    unsafe {
        core::arch::asm!("dsb ish", options(nostack, preserves_flags));
    }
    addr = start;
    while addr < end {
        // SAFETY: `kvirt` points to a valid mapped 4 KiB RAM page.
        unsafe {
            core::arch::asm!("ic ivau, {a}", a = in(reg) addr, options(nostack, preserves_flags));
        }
        addr += iline;
    }
    // SAFETY: Barrier ensures instruction fetch observes invalidated lines.
    unsafe {
        core::arch::asm!("dsb ish", "isb", options(nostack, preserves_flags));
    }
}

#[cfg(not(target_arch = "aarch64"))]
pub fn sync_icache_page(_kvirt: u64) {}

/// Trait abstracting allocation and access to 4 KiB page-table pages so the
/// 4-level walk, map, unmap, protect, and COW fork logic is host-testable.
pub trait TableMemory {
    /// Allocate a zeroed 4 KiB table frame and return its physical address.
    fn alloc_table(&mut self) -> Option<u64>;
    /// Free a previously allocated table frame.
    fn free_table(&mut self, phys: u64);
    /// Read entry `index` (0..512) from the table at `table_phys`.
    fn read_entry(&self, table_phys: u64, index: usize) -> u64;
    /// Write entry `index` (0..512) in the table at `table_phys`.
    fn write_entry(&mut self, table_phys: u64, index: usize, val: u64);
    /// Increment the reference count of a mapped data frame (for COW fork).
    fn inc_frame_ref(&mut self, phys: u64);
    /// Decrement the reference count of a mapped data frame.
    fn dec_frame_ref(&mut self, phys: u64);
}

/// 4-level AArch64 TTBR0 page-table controller over an injectable [`TableMemory`].
pub struct PgTable {
    root_phys: u64,
}

impl PgTable {
    /// Allocate a new empty L0 root table.
    pub fn new(mem: &mut impl TableMemory) -> Option<Self> {
        let root_phys = mem.alloc_table()?;
        Some(Self { root_phys })
    }

    /// Physical address of the L0 root table.
    #[inline]
    pub const fn root_phys(&self) -> u64 {
        self.root_phys
    }

    /// Walk L0..L3 for `va` and return `(phys, PteFlags)` if mapped.
    pub fn walk(&self, mem: &impl TableMemory, va: u64) -> Option<(u64, PteFlags)> {
        let idx = va_indices(va);
        let mut table = self.root_phys;
        for &i in &idx[..3] {
            let entry = mem.read_entry(table, i);
            if (entry & PTE_VALID) == 0 || (entry & PTE_TABLE_OR_PAGE) == 0 {
                return None;
            }
            table = entry & PTE_ADDR_MASK;
        }
        let leaf = mem.read_entry(table, idx[3]);
        decode_leaf_pte(leaf)
    }

    /// Map a single 4 KiB page at `va` -> `phys` with `flags`.
    pub fn map_page(
        &self,
        mem: &mut impl TableMemory,
        va: u64,
        phys: u64,
        flags: PteFlags,
        batch: &mut TlbBatch,
    ) -> bool {
        let idx = va_indices(va);
        let mut table = self.root_phys;
        for &i in &idx[..3] {
            let entry = mem.read_entry(table, i);
            if (entry & PTE_VALID) == 0 {
                let next = match mem.alloc_table() {
                    Some(p) => p,
                    None => return false,
                };
                mem.write_entry(
                    table,
                    i,
                    (next & PTE_ADDR_MASK) | PTE_VALID | PTE_TABLE_OR_PAGE,
                );
                table = next;
            } else {
                table = entry & PTE_ADDR_MASK;
            }
        }
        let prev = mem.read_entry(table, idx[3]);
        if let Some((old_phys, _)) = decode_leaf_pte(prev) {
            batch.defer_free_phys(old_phys);
            batch.add_page(va);
        }
        let leaf = encode_leaf_pte(phys, flags);
        mem.write_entry(table, idx[3], leaf);
        if flags.exec {
            sync_icache_page(phys);
        }
        true
    }

    /// Unmap `[start, start + len)` and queue freed frames in `batch`.
    pub fn unmap_range(
        &self,
        mem: &mut impl TableMemory,
        start: u64,
        len: u64,
        batch: &mut TlbBatch,
    ) {
        let mut va = start & !PAGE_MASK;
        let end = va.saturating_add(len);
        while va < end {
            if let Some(leaf_phys) = self.clear_leaf(mem, va) {
                batch.defer_free_phys(leaf_phys);
                batch.add_page(va);
            }
            va += PAGE_SIZE;
        }
    }

    /// Change protection bits on existing mapped pages in `[start, start + len)`.
    pub fn protect_range(
        &self,
        mem: &mut impl TableMemory,
        start: u64,
        len: u64,
        prot: VmaProt,
        batch: &mut TlbBatch,
    ) {
        let mut va = start & !PAGE_MASK;
        let end = va.saturating_add(len);
        while va < end {
            if let Some((phys, old)) = self.walk(mem, va) {
                let flags = PteFlags::from_prot(prot, old.cow, old.zero);
                let _ = self.map_page(mem, va, phys, flags, batch);
                batch.add_page(va);
            }
            va += PAGE_SIZE;
        }
    }

    /// Clone mappings in `[start, start + len)` into `child` for `fork()`,
    /// marking writable entries COW/RO on both sides and bumping frame refcounts.
    pub fn fork_copy_cow(
        &self,
        child: &PgTable,
        mem: &mut impl TableMemory,
        start: u64,
        len: u64,
        batch: &mut TlbBatch,
    ) -> bool {
        let mut va = start & !PAGE_MASK;
        let end = va.saturating_add(len);
        while va < end {
            if let Some((phys, mut flags)) = self.walk(mem, va) {
                if flags.write {
                    flags.write = false;
                    flags.cow = true;
                    let _ = self.set_leaf_direct(mem, va, encode_leaf_pte(phys, flags));
                    batch.add_page(va);
                }
                mem.inc_frame_ref(phys);
                if !child.map_page(mem, va, phys, flags, batch) {
                    mem.dec_frame_ref(phys);
                    return false;
                }
            }
            va += PAGE_SIZE;
        }
        true
    }

    fn clear_leaf(&self, mem: &mut impl TableMemory, va: u64) -> Option<u64> {
        let idx = va_indices(va);
        let mut table = self.root_phys;
        for &i in &idx[..3] {
            let entry = mem.read_entry(table, i);
            if (entry & PTE_VALID) == 0 {
                return None;
            }
            table = entry & PTE_ADDR_MASK;
        }
        let leaf = mem.read_entry(table, idx[3]);
        let (phys, _) = decode_leaf_pte(leaf)?;
        mem.write_entry(table, idx[3], 0);
        Some(phys)
    }

    fn set_leaf_direct(&self, mem: &mut impl TableMemory, va: u64, val: u64) -> bool {
        let idx = va_indices(va);
        let mut table = self.root_phys;
        for &i in &idx[..3] {
            let entry = mem.read_entry(table, i);
            if (entry & PTE_VALID) == 0 {
                return false;
            }
            table = entry & PTE_ADDR_MASK;
        }
        mem.write_entry(table, idx[3], val);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;

    #[derive(Default)]
    struct MockTableMem {
        next_phys: u64,
        tables: BTreeMap<u64, alloc::boxed::Box<[u64; 512]>>,
        refs: BTreeMap<u64, usize>,
    }

    impl MockTableMem {
        fn new() -> Self {
            Self {
                next_phys: 0x10_0000,
                tables: BTreeMap::new(),
                refs: BTreeMap::new(),
            }
        }
    }

    impl TableMemory for MockTableMem {
        fn alloc_table(&mut self) -> Option<u64> {
            let phys = self.next_phys;
            self.next_phys += PAGE_SIZE;
            self.tables
                .insert(phys, alloc::boxed::Box::new([0u64; 512]));
            Some(phys)
        }

        fn free_table(&mut self, phys: u64) {
            self.tables.remove(&phys);
        }

        fn read_entry(&self, table_phys: u64, index: usize) -> u64 {
            self.tables.get(&table_phys).map(|t| t[index]).unwrap_or(0)
        }

        fn write_entry(&mut self, table_phys: u64, index: usize, val: u64) {
            if let Some(t) = self.tables.get_mut(&table_phys) {
                t[index] = val;
            }
        }

        fn inc_frame_ref(&mut self, phys: u64) {
            *self.refs.entry(phys).or_insert(1) += 1;
        }

        fn dec_frame_ref(&mut self, phys: u64) {
            if let Some(c) = self.refs.get_mut(&phys) {
                *c = c.saturating_sub(1);
            }
        }
    }

    #[test]
    fn leaf_pte_roundtrip() {
        let prot = VmaProt::from_bits(VmaProt::READ.bits() | VmaProt::EXEC.bits());
        let flags = PteFlags::from_prot(prot, false, false);
        let pte = encode_leaf_pte(0x0040_2000, flags);
        let (phys, decoded) = decode_leaf_pte(pte).expect("valid pte");
        assert_eq!(phys, 0x0040_2000);
        assert!(decoded.read);
        assert!(!decoded.write);
        assert!(decoded.exec);
        assert!(!decoded.cow);
    }

    #[test]
    fn va_indices_split_48bit_address() {
        let va = 0x0000_0001_0020_3000_u64;
        assert_eq!(va_indices(va), [0, 4, 1, 3]);
    }

    #[test]
    fn tlb_batch_upgrades_to_full_asid() {
        let mut batch = TlbBatch::new();
        for i in 0..(TLB_FULL_ASID_THRESHOLD + 2) {
            batch.add_page((i as u64) * PAGE_SIZE);
        }
        assert!(batch.is_full_asid());
        assert!(batch.addrs().is_empty());
    }

    #[test]
    fn pgtable_map_walk_cow_fork_and_unmap() {
        let mut mem = MockTableMem::new();
        let parent = PgTable::new(&mut mem).expect("parent root");
        let child = PgTable::new(&mut mem).expect("child root");
        let mut batch = TlbBatch::new();
        let va = 0x40_0000_u64;
        let phys = 0x200_0000_u64;
        let rw = PteFlags {
            read: true,
            write: true,
            exec: false,
            cow: false,
            zero: false,
        };
        assert!(parent.map_page(&mut mem, va, phys, rw, &mut batch));
        assert_eq!(parent.walk(&mem, va), Some((phys, rw)));
        assert!(parent.fork_copy_cow(&child, &mut mem, va, PAGE_SIZE, &mut batch));
        assert_eq!(mem.refs.get(&phys).copied(), Some(2));
        let (_, pflags) = parent.walk(&mem, va).expect("parent mapped");
        let (_, cflags) = child.walk(&mem, va).expect("child mapped");
        assert!(pflags.cow && !pflags.write);
        assert!(cflags.cow && !cflags.write);
        parent.unmap_range(&mut mem, va, PAGE_SIZE, &mut batch);
        assert_eq!(parent.walk(&mem, va), None);
        assert_eq!(batch.take_deferred_free(), alloc::vec![phys]);
    }
}

/// User read-only data PTE (EL0 read, UXN+PXN).
pub const PTE_USER_RO: u64 = PTE_VALID
    | PTE_TABLE_OR_PAGE
    | PTE_AF
    | PTE_NG
    | PTE_SH_INNER
    | PTE_ATTR_NORMAL
    | PTE_AP_USER_RO
    | PTE_UXN
    | PTE_PXN;
/// User read-write data PTE (EL0 RW, UXN+PXN).
pub const PTE_USER_RW: u64 = PTE_VALID
    | PTE_TABLE_OR_PAGE
    | PTE_AF
    | PTE_NG
    | PTE_SH_INNER
    | PTE_ATTR_NORMAL
    | PTE_AP_USER_RW
    | PTE_UXN
    | PTE_PXN;
/// User read-execute code PTE (EL0 RX, PXN).
pub const PTE_USER_RX: u64 = PTE_VALID
    | PTE_TABLE_OR_PAGE
    | PTE_AF
    | PTE_NG
    | PTE_SH_INNER
    | PTE_ATTR_NORMAL
    | PTE_AP_USER_RO
    | PTE_PXN;
/// User read-write-execute PTE (for legacy RWX PT_LOAD segments, PXN).
pub const PTE_USER_RWX: u64 = PTE_VALID
    | PTE_TABLE_OR_PAGE
    | PTE_AF
    | PTE_NG
    | PTE_SH_INNER
    | PTE_ATTR_NORMAL
    | PTE_AP_USER_RW
    | PTE_PXN;
/// Copy-on-write software bit (alias for [`PTE_SW_COW`]).
pub const PTE_COW: u64 = PTE_SW_COW;

/// Default user heap start virtual address.
pub use crate::memory::USER_HEAP_START;

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
mod hw_ops {
    use super::*;
    use crate::memory::aspace::KernelTables;
    use crate::memory::{frame_alloc, paging, PhysAddr};

    const AP_READ_ONLY_BIT: u64 = 1 << 7;
    const AP_MASK: u64 = 3 << 6;

    /// Release the physical frame behind one valid user leaf descriptor.
    pub fn release_leaf(entry: u64) {
        let pa = entry & PTE_ADDR_MASK;
        crate::memory::page::put_frame(PhysAddr::new(pa));
    }

    fn flush_user_page(va: u64) {
        crate::arch::cpu::dsb();
        // SAFETY: TLB maintenance only discards cached translations.
        unsafe { core::arch::asm!("tlbi vaae1is, {}", in(reg) va >> 12) };
        crate::arch::cpu::dsb();
        crate::arch::cpu::isb();
    }

    fn is_user_page(va: u64) -> bool {
        (crate::memory::USER_WINDOW_START..crate::memory::USER_WINDOW_END).contains(&va)
    }

    /// Map a 4 KiB page into a user TTBR0 root.
    ///
    /// # Safety
    /// Caller must ensure `pa` is a valid physical frame and `flags` is appropriate.
    pub unsafe fn map_user_page(ttbr0_phys: u64, va: u64, pa: u64, flags: u64) {
        if !is_user_page(va) {
            return;
        }
        let _ = paging::set_page(&mut KernelTables, ttbr0_phys, va, pa | flags);
        flush_user_page(va);
    }

    /// Unmap a 4 KiB page from a user TTBR0 root and return its old physical address.
    ///
    /// # Safety
    /// Caller must ensure `ttbr0_phys` is a valid user root table.
    pub unsafe fn unmap_user_page(ttbr0_phys: u64, va: u64) -> Option<u64> {
        let old = get_user_pte(ttbr0_phys, va)?;
        paging::set_page(&mut KernelTables, ttbr0_phys, va, 0)?;
        flush_user_page(va);
        Some(old & PTE_ADDR_MASK)
    }

    /// Look up the raw leaf PTE for `va` in `ttbr0_phys`.
    ///
    /// # Safety
    /// Caller must ensure `ttbr0_phys` is a valid user root table.
    pub unsafe fn get_user_pte(ttbr0_phys: u64, va: u64) -> Option<u64> {
        if !is_user_page(va) {
            return None;
        }
        paging::lookup(&KernelTables, ttbr0_phys, va).map(|(entry, _)| entry)
    }

    /// Mark all writable user pages in `ttbr0_phys` as read-only COW.
    ///
    /// # Safety
    /// Caller must ensure `ttbr0_phys` is a valid user root table.
    pub unsafe fn cow_mark_all(ttbr0_phys: u64) {
        paging::update_leaves(&mut KernelTables, ttbr0_phys, &mut |_, entry, _| {
            let writable = entry & AP_READ_ONLY_BIT == 0;
            if entry & PTE_NG == 0 || entry & PTE_COW != 0 || !writable {
                return entry;
            }
            (entry & !AP_MASK) | PTE_AP_USER_RO | PTE_COW
        });
        core::arch::asm!("tlbi vmalle1is", "dsb ish", "isb");
    }

    /// Shallow-copy every user leaf from `src_ttbr0` to `dst_ttbr0` and bump refcounts.
    pub fn copy_page_tables(src_ttbr0: u64, dst_ttbr0: u64) -> Option<()> {
        let mut copied = Some(());
        paging::update_leaves(&mut KernelTables, src_ttbr0, &mut |va, entry, _| {
            crate::memory::page::cow_ref(entry & PTE_ADDR_MASK);
            copied =
                copied.and_then(|()| paging::set_page(&mut KernelTables, dst_ttbr0, va, entry));
            entry
        });
        crate::arch::cpu::dsb();
        copied
    }

    /// Resolve a COW write fault on `va` in `ttbr0_phys`.
    pub fn handle_cow_fault(ttbr0_phys: u64, va: u64) -> bool {
        // SAFETY: `ttbr0_phys` is a live user root table.
        let Some(pte) = (unsafe { get_user_pte(ttbr0_phys, va) }) else {
            return false;
        };
        if pte & PTE_COW == 0 {
            return false;
        }
        let old_pa = pte & PTE_ADDR_MASK;
        let va_aligned = va & !PAGE_MASK;
        if !crate::memory::page::cow_is_shared(old_pa) {
            // SAFETY: sole owner promotes in-place to RW.
            unsafe { map_user_page(ttbr0_phys, va_aligned, old_pa, PTE_USER_RW) };
            return true;
        }
        let Some(new_frame) = frame_alloc::allocate_frame() else {
            return false;
        };
        let src = (crate::memory::PHYS_MAP_OFFSET + old_pa) as *const u8;
        let dst = (crate::memory::PHYS_MAP_OFFSET + new_frame.0) as *mut u8;
        // SAFETY: both frames are valid linear-mapped 4 KiB pages.
        unsafe {
            core::ptr::copy_nonoverlapping(src, dst, PAGE_SIZE as usize);
            crate::arch::cpu::dsb();
            map_user_page(ttbr0_phys, va_aligned, new_frame.0, PTE_USER_RW);
        }
        crate::memory::page::put_frame(PhysAddr::new(old_pa));
        true
    }
}

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
pub use hw_ops::{
    copy_page_tables, cow_mark_all, get_user_pte, handle_cow_fault, map_user_page, release_leaf,
    unmap_user_page,
};

#[cfg(not(all(target_arch = "aarch64", not(feature = "std"))))]
mod host_stubs {
    /// Release the physical frame behind one valid user leaf descriptor (host stub).
    pub fn release_leaf(_entry: u64) {}
    /// Map a 4 KiB page into a user TTBR0 root (host stub).
    ///
    /// # Safety
    /// No-op on host builds.
    pub unsafe fn map_user_page(_ttbr0_phys: u64, _va: u64, _pa: u64, _flags: u64) {}
    /// Unmap a 4 KiB page from a user TTBR0 root (host stub).
    ///
    /// # Safety
    /// No-op on host builds.
    pub unsafe fn unmap_user_page(_ttbr0_phys: u64, _va: u64) -> Option<u64> {
        None
    }
    /// Look up the raw leaf PTE for `va` (host stub).
    ///
    /// # Safety
    /// No-op on host builds.
    pub unsafe fn get_user_pte(_ttbr0_phys: u64, _va: u64) -> Option<u64> {
        None
    }
    /// Mark all writable user pages as read-only COW (host stub).
    ///
    /// # Safety
    /// No-op on host builds.
    pub unsafe fn cow_mark_all(_ttbr0_phys: u64) {}
    /// Shallow-copy every user leaf from `src_ttbr0` to `dst_ttbr0` (host stub).
    pub fn copy_page_tables(_src_ttbr0: u64, _dst_ttbr0: u64) -> Option<()> {
        Some(())
    }
    /// Resolve a COW write fault (host stub).
    pub fn handle_cow_fault(_ttbr0_phys: u64, _va: u64) -> bool {
        false
    }
}

#[cfg(not(all(target_arch = "aarch64", not(feature = "std"))))]
pub use host_stubs::{
    copy_page_tables, cow_mark_all, get_user_pte, handle_cow_fault, map_user_page, release_leaf,
    unmap_user_page,
};
