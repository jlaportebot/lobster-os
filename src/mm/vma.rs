//! Pure virtual memory area (`Vma`) tree backed by a `BTreeMap<u64, Vma>`.
//!
//! Supports insert, split, adjacent merge, top-down gap search, `mprotect`,
//! `munmap`, `MAP_FIXED`, `MAP_FIXED_NOREPLACE`, `mremap`, and stack growth
//! with an 8 MiB limit and 1 MiB guard gap below the stack VMA.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Architectural page size in bytes.
pub const PAGE_SIZE: u64 = 4096;
/// Mask for page-aligned addresses.
pub const PAGE_MASK: u64 = PAGE_SIZE - 1;
/// Lowest virtual address handed out by automatic mmap placement.
pub const USER_MIN_ADDR: u64 = 0x1_0000;
/// Default maximum stack size (8 MiB).
pub const STACK_MAX_SIZE: u64 = 8 * 1024 * 1024;
/// Guard gap kept below a `GROWSDOWN` stack mapping (1 MiB).
pub const STACK_GUARD_GAP: u64 = 1024 * 1024;

/// Protection bits for a virtual memory area.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct VmaProt(u8);

impl VmaProt {
    pub const NONE: Self = Self(0);
    pub const READ: Self = Self(1 << 0);
    pub const WRITE: Self = Self(1 << 1);
    pub const EXEC: Self = Self(1 << 2);

    /// Construct from raw `PROT_*` bits (masked to R|W|X).
    #[inline]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & 0x7)
    }

    /// Raw protection bits.
    #[inline]
    pub const fn bits(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn is_read(self) -> bool {
        (self.0 & Self::READ.0) != 0
    }

    #[inline]
    pub const fn is_write(self) -> bool {
        (self.0 & Self::WRITE.0) != 0
    }

    #[inline]
    pub const fn is_exec(self) -> bool {
        (self.0 & Self::EXEC.0) != 0
    }
}

/// Behavioral flags for a virtual memory area.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct VmaFlags(u16);

impl VmaFlags {
    pub const NONE: Self = Self(0);
    pub const SHARED: Self = Self(1 << 0);
    pub const PRIVATE: Self = Self(1 << 1);
    pub const ANONYMOUS: Self = Self(1 << 2);
    pub const GROWSDOWN: Self = Self(1 << 3);
    pub const LOCKED: Self = Self(1 << 4);

    #[inline]
    pub const fn from_bits(bits: u16) -> Self {
        Self(bits)
    }

    #[inline]
    pub const fn bits(self) -> u16 {
        self.0
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn is_shared(self) -> bool {
        (self.0 & Self::SHARED.0) != 0
    }

    #[inline]
    pub const fn is_anon(self) -> bool {
        (self.0 & Self::ANONYMOUS.0) != 0
    }

    #[inline]
    pub const fn is_growsdown(self) -> bool {
        (self.0 & Self::GROWSDOWN.0) != 0
    }

    #[inline]
    pub const fn is_locked(self) -> bool {
        (self.0 & Self::LOCKED.0) != 0
    }

    #[inline]
    pub const fn with_locked(self, locked: bool) -> Self {
        if locked {
            Self(self.0 | Self::LOCKED.0)
        } else {
            Self(self.0 & !Self::LOCKED.0)
        }
    }
}

/// Backing store for a virtual memory area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmaBacking {
    Anon,
    File {
        /// Inode identifier from the VFS.
        inode: u64,
        /// Byte offset within the file corresponding to `vma.start`.
        offset: u64,
        /// Valid mapped file length in bytes from `offset` (for SIGBUS check).
        file_size: u64,
    },
}

/// A single contiguous virtual memory area `[start, end)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vma {
    pub start: u64,
    pub end: u64,
    pub prot: VmaProt,
    pub flags: VmaFlags,
    pub backing: VmaBacking,
}

impl Vma {
    #[inline]
    pub const fn len(&self) -> u64 {
        self.end - self.start
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.end <= self.start
    }

    #[inline]
    pub const fn contains(&self, addr: u64) -> bool {
        addr >= self.start && addr < self.end
    }

    /// Return a sub-range `[new_start, new_end)` adjusting file offset.
    pub fn slice(&self, new_start: u64, new_end: u64) -> Self {
        let delta = new_start - self.start;
        let backing = match self.backing {
            VmaBacking::Anon => VmaBacking::Anon,
            VmaBacking::File {
                inode,
                offset,
                file_size,
            } => VmaBacking::File {
                inode,
                offset: offset.saturating_add(delta),
                file_size,
            },
        };
        Self {
            start: new_start,
            end: new_end,
            prot: self.prot,
            flags: self.flags,
            backing,
        }
    }

    /// Whether `self` immediately precedes `next` and shares attributes.
    pub fn can_merge_with(&self, next: &Self) -> bool {
        if self.end != next.start || self.prot != next.prot || self.flags != next.flags {
            return false;
        }
        match (self.backing, next.backing) {
            (VmaBacking::Anon, VmaBacking::Anon) => true,
            (
                VmaBacking::File {
                    inode: i1,
                    offset: o1,
                    file_size: s1,
                },
                VmaBacking::File {
                    inode: i2,
                    offset: o2,
                    file_size: s2,
                },
            ) => i1 == i2 && s1 == s2 && o1.saturating_add(self.len()) == o2,
            _ => false,
        }
    }
}

/// Errors returned by [`VmaTree`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmaError {
    InvalidRange,
    Unaligned,
    NoSpace,
    AddressInUse,
    NotFound,
}

/// Non-overlapping, page-aligned set of VMAs keyed by `start`.
#[derive(Clone, Debug, Default)]
pub struct VmaTree {
    map: BTreeMap<u64, Vma>,
}

impl VmaTree {
    pub const fn new() -> Self {
        Self {
            map: BTreeMap::new(),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Vma> {
        self.map.values()
    }

    /// Return the VMA containing `addr`, if any.
    pub fn find(&self, addr: u64) -> Option<&Vma> {
        let (_, vma) = self.map.range(..=addr).next_back()?;
        if addr < vma.end {
            Some(vma)
        } else {
            None
        }
    }

    /// Mutable lookup for the VMA containing `addr`.
    pub fn find_mut(&mut self, addr: u64) -> Option<&mut Vma> {
        let (_, vma) = self.map.range_mut(..=addr).next_back()?;
        if addr < vma.end {
            Some(vma)
        } else {
            None
        }
    }

    /// Total mapped bytes across all VMAs.
    pub fn total_bytes(&self) -> u64 {
        self.map.values().map(Vma::len).sum()
    }

    /// Total mapped 4 KiB pages across all VMAs.
    pub fn total_pages(&self) -> u64 {
        self.total_bytes() / PAGE_SIZE
    }

    /// Check if `[start, end)` overlaps any existing VMA.
    pub fn has_overlap(&self, start: u64, end: u64) -> bool {
        if let Some((_, prev)) = self.map.range(..end).next_back() {
            return prev.end > start;
        }
        false
    }

    /// Insert a new non-overlapping VMA, merging with compatible neighbors.
    pub fn insert(&mut self, mut vma: Vma) -> Result<(), VmaError> {
        validate_vma(&vma)?;
        if self.has_overlap(vma.start, vma.end) {
            return Err(VmaError::AddressInUse);
        }
        self.merge_prev(&mut vma);
        self.merge_next(&mut vma);
        self.map.insert(vma.start, vma);
        Ok(())
    }

    /// Insert a VMA at a fixed address (`MAP_FIXED` or `MAP_FIXED_NOREPLACE`).
    pub fn insert_fixed(&mut self, vma: Vma, noreplace: bool) -> Result<Vec<Vma>, VmaError> {
        validate_vma(&vma)?;
        if noreplace && self.has_overlap(vma.start, vma.end) {
            return Err(VmaError::AddressInUse);
        }
        let removed = self.unmap(vma.start, vma.len())?;
        self.insert(vma)?;
        Ok(removed)
    }

    /// Remove `[start, start + len)`, splitting boundary VMAs as needed.
    /// Returns the exact sub-ranges that were unmapped.
    pub fn unmap(&mut self, start: u64, len: u64) -> Result<Vec<Vma>, VmaError> {
        let end = validate_range(start, len)?;
        let keys = self.overlapping_keys(start, end);
        let mut removed = Vec::new();
        for key in keys {
            if let Some(vma) = self.map.remove(&key) {
                self.split_and_keep(vma, start, end, &mut removed);
            }
        }
        Ok(removed)
    }

    /// Change protection bits for `[start, start + len)`.
    pub fn protect(&mut self, start: u64, len: u64, prot: VmaProt) -> Result<(), VmaError> {
        let end = validate_range(start, len)?;
        let keys = self.overlapping_keys(start, end);
        let mut to_insert = Vec::new();
        for key in keys {
            if let Some(vma) = self.map.remove(&key) {
                self.split_for_protect(vma, start, end, prot, &mut to_insert);
            }
        }
        for vma in to_insert {
            self.insert(vma)?;
        }
        Ok(())
    }

    /// Find an unmapped aligned range of `len` bytes searching top-down from `mmap_base`.
    pub fn find_gap_top_down(
        &self,
        len: u64,
        hint: u64,
        mmap_base: u64,
        align: u64,
    ) -> Option<u64> {
        if len == 0 || (len & PAGE_MASK) != 0 {
            return None;
        }
        let eff_align = align.max(PAGE_SIZE);
        if hint >= USER_MIN_ADDR && (hint & (eff_align - 1)) == 0 {
            if let Some(hint_end) = hint.checked_add(len) {
                if hint_end <= mmap_base && !self.has_overlap(hint, hint_end) {
                    return Some(hint);
                }
            }
        }
        self.scan_gap_top_down(len, mmap_base, eff_align)
    }

    /// Resize or move a mapping anchored at `old_start`.
    pub fn mremap(
        &mut self,
        old_start: u64,
        old_len: u64,
        new_len: u64,
        mmap_base: u64,
        may_move: bool,
    ) -> Result<u64, VmaError> {
        let old_end = validate_range(old_start, old_len)?;
        if new_len == 0 || (new_len & PAGE_MASK) != 0 {
            return Err(VmaError::InvalidRange);
        }
        if new_len <= old_len {
            if new_len < old_len {
                let _ = self.unmap(old_start + new_len, old_len - new_len)?;
            }
            return Ok(old_start);
        }
        let vma = self.find(old_start).cloned().ok_or(VmaError::NotFound)?;
        let extra = new_len - old_len;
        if let Some(new_end) = old_end.checked_add(extra) {
            if new_end <= mmap_base && !self.has_overlap(old_end, new_end) {
                let mut grown = vma.slice(old_start, old_end);
                grown.end = new_end;
                let _ = self.unmap(old_start, old_len)?;
                self.insert(grown)?;
                return Ok(old_start);
            }
        }
        if !may_move {
            return Err(VmaError::NoSpace);
        }
        let dst = self
            .find_gap_top_down(new_len, 0, mmap_base, PAGE_SIZE)
            .ok_or(VmaError::NoSpace)?;
        let mut moved = vma.slice(old_start, old_end);
        moved.start = dst;
        moved.end = dst + new_len;
        let _ = self.unmap(old_start, old_len)?;
        self.insert(moved)?;
        Ok(dst)
    }

    /// If `addr` falls just below a `GROWSDOWN` stack VMA within the 8 MiB limit
    /// and outside the 1 MiB guard gap, return `(new_start, old_start)`.
    pub fn find_stack_growth(&self, addr: u64) -> Option<(u64, u64)> {
        let (_, vma) = self.map.range(addr..).next()?;
        if !vma.flags.is_growsdown() {
            return None;
        }
        let new_start = addr & !PAGE_MASK;
        if new_start >= vma.start {
            return None;
        }
        let new_size = vma.end.checked_sub(new_start)?;
        if new_size > STACK_MAX_SIZE {
            return None;
        }
        let guard_floor = new_start.checked_sub(STACK_GUARD_GAP)?;
        if guard_floor < USER_MIN_ADDR || self.has_overlap(guard_floor, vma.start) {
            return None;
        }
        Some((new_start, vma.start))
    }

    fn scan_gap_top_down(&self, len: u64, upper: u64, align: u64) -> Option<u64> {
        let mut limit = upper;
        for (_, vma) in self.map.range(..upper).rev() {
            if vma.end <= limit {
                if let Some(cand) = align_down_fit(limit, len, align) {
                    if cand >= vma.end && cand >= USER_MIN_ADDR {
                        return Some(cand);
                    }
                }
            }
            if vma.start < limit {
                limit = vma.start;
            }
        }
        let cand = align_down_fit(limit, len, align)?;
        if cand >= USER_MIN_ADDR {
            Some(cand)
        } else {
            None
        }
    }

    fn overlapping_keys(&self, start: u64, end: u64) -> Vec<u64> {
        let first = self
            .map
            .range(..=start)
            .next_back()
            .filter(|(_, v)| v.end > start)
            .map(|(k, _)| *k);
        let mut keys = Vec::new();
        if let Some(k) = first {
            keys.push(k);
        }
        for (&k, _) in self.map.range(start..end) {
            if Some(k) != first {
                keys.push(k);
            }
        }
        keys
    }

    fn merge_prev(&mut self, vma: &mut Vma) {
        let prev_key = self
            .map
            .range(..vma.start)
            .next_back()
            .filter(|(_, p)| p.can_merge_with(vma))
            .map(|(&k, _)| k);
        if let Some(key) = prev_key {
            if let Some(mut prev) = self.map.remove(&key) {
                prev.end = vma.end;
                *vma = prev;
            }
        }
    }

    fn merge_next(&mut self, vma: &mut Vma) {
        let can_merge = self
            .map
            .get(&vma.end)
            .map(|n| vma.can_merge_with(n))
            .unwrap_or(false);
        if can_merge {
            if let Some(next) = self.map.remove(&vma.end) {
                vma.end = next.end;
            }
        }
    }

    fn split_and_keep(&mut self, vma: Vma, start: u64, end: u64, removed: &mut Vec<Vma>) {
        if vma.start < start {
            let left = vma.slice(vma.start, start);
            self.map.insert(left.start, left);
        }
        if vma.end > end {
            let right = vma.slice(end, vma.end);
            self.map.insert(right.start, right);
        }
        let rem_start = vma.start.max(start);
        let rem_end = vma.end.min(end);
        removed.push(vma.slice(rem_start, rem_end));
    }

    fn split_for_protect(&self, vma: Vma, start: u64, end: u64, prot: VmaProt, out: &mut Vec<Vma>) {
        if vma.start < start {
            out.push(vma.slice(vma.start, start));
        }
        let mid_start = vma.start.max(start);
        let mid_end = vma.end.min(end);
        let mut mid = vma.slice(mid_start, mid_end);
        mid.prot = prot;
        out.push(mid);
        if vma.end > end {
            out.push(vma.slice(end, vma.end));
        }
    }
}

fn validate_range(start: u64, len: u64) -> Result<u64, VmaError> {
    if len == 0 {
        return Err(VmaError::InvalidRange);
    }
    if (start & PAGE_MASK) != 0 || (len & PAGE_MASK) != 0 {
        return Err(VmaError::Unaligned);
    }
    start.checked_add(len).ok_or(VmaError::InvalidRange)
}

fn validate_vma(vma: &Vma) -> Result<(), VmaError> {
    if vma.end <= vma.start {
        return Err(VmaError::InvalidRange);
    }
    if (vma.start & PAGE_MASK) != 0 || (vma.end & PAGE_MASK) != 0 {
        return Err(VmaError::Unaligned);
    }
    Ok(())
}

fn align_down_fit(limit: u64, len: u64, align: u64) -> Option<u64> {
    let raw = limit.checked_sub(len)?;
    Some(raw & !(align - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct PageState {
        prot: VmaProt,
        flags: VmaFlags,
        inode: Option<(u64, u64)>,
    }

    struct Xorshift64(u64);

    impl Xorshift64 {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
    }

    fn ref_apply_map(ref_map: &mut BTreeMap<u64, PageState>, vma: &Vma) {
        let mut addr = vma.start;
        while addr < vma.end {
            let inode = match vma.backing {
                VmaBacking::Anon => None,
                VmaBacking::File { inode, offset, .. } => {
                    Some((inode, offset + (addr - vma.start)))
                }
            };
            ref_map.insert(
                addr,
                PageState {
                    prot: vma.prot,
                    flags: vma.flags,
                    inode,
                },
            );
            addr += PAGE_SIZE;
        }
    }

    fn assert_matches_model(
        tree: &VmaTree,
        ref_map: &BTreeMap<u64, PageState>,
        base: u64,
        pages: u64,
    ) {
        for p in 0..pages {
            let addr = base + p * PAGE_SIZE;
            let got = tree.find(addr).map(|v| {
                let inode = match v.backing {
                    VmaBacking::Anon => None,
                    VmaBacking::File { inode, offset, .. } => {
                        Some((inode, offset + (addr - v.start)))
                    }
                };
                PageState {
                    prot: v.prot,
                    flags: v.flags,
                    inode,
                }
            });
            assert_eq!(
                got,
                ref_map.get(&addr).copied(),
                "mismatch at addr {addr:#x}"
            );
        }
    }

    fn check_invariants(tree: &VmaTree) {
        let mut prev_end = 0u64;
        for vma in tree.iter() {
            assert!(vma.start < vma.end);
            assert!(vma.start >= prev_end);
            prev_end = vma.end;
        }
    }

    #[test]
    fn model_test_10000_random_ops() {
        let base: u64 = 0x10_0000;
        let pages: u64 = 64;
        let mmap_base: u64 = base + pages * PAGE_SIZE;
        let mut rng = Xorshift64(0xC0FF_EE42_CAFE_BABE);
        let mut tree = VmaTree::new();
        let mut ref_map: BTreeMap<u64, PageState> = BTreeMap::new();

        for _ in 0..10_000 {
            let op = rng.next() % 5;
            let p_off = rng.next() % pages;
            let p_len = 1 + (rng.next() % (pages - p_off).min(8));
            let start = base + p_off * PAGE_SIZE;
            let len = p_len * PAGE_SIZE;
            let prot = VmaProt::from_bits((rng.next() % 8) as u8);
            let flags = if (rng.next() & 1) == 0 {
                VmaFlags::PRIVATE.union(VmaFlags::ANONYMOUS)
            } else {
                VmaFlags::SHARED.union(VmaFlags::ANONYMOUS)
            };
            let vma = Vma {
                start,
                end: start + len,
                prot,
                flags,
                backing: VmaBacking::Anon,
            };

            match op {
                0 => {
                    let ok_tree = tree.insert(vma.clone()).is_ok();
                    let ok_ref =
                        (0..p_len).all(|i| !ref_map.contains_key(&(start + i * PAGE_SIZE)));
                    assert_eq!(ok_tree, ok_ref);
                    if ok_ref {
                        ref_apply_map(&mut ref_map, &vma);
                    }
                }
                1 => {
                    let _ = tree.insert_fixed(vma.clone(), false);
                    ref_apply_map(&mut ref_map, &vma);
                }
                2 => {
                    let ok_tree = tree.insert_fixed(vma.clone(), true).is_ok();
                    let ok_ref =
                        (0..p_len).all(|i| !ref_map.contains_key(&(start + i * PAGE_SIZE)));
                    assert_eq!(ok_tree, ok_ref);
                    if ok_ref {
                        ref_apply_map(&mut ref_map, &vma);
                    }
                }
                3 => {
                    let _ = tree.unmap(start, len);
                    for i in 0..p_len {
                        ref_map.remove(&(start + i * PAGE_SIZE));
                    }
                }
                _ => {
                    let _ = tree.protect(start, len, prot);
                    for i in 0..p_len {
                        if let Some(st) = ref_map.get_mut(&(start + i * PAGE_SIZE)) {
                            st.prot = prot;
                        }
                    }
                }
            }
            if (rng.next() % 16) == 0 {
                check_invariants(&tree);
                assert_matches_model(&tree, &ref_map, base, pages);
            }
        }
        let gap = tree.find_gap_top_down(PAGE_SIZE, 0, mmap_base, PAGE_SIZE);
        if let Some(addr) = gap {
            assert!(!tree.has_overlap(addr, addr + PAGE_SIZE));
        }
        check_invariants(&tree);
        assert_matches_model(&tree, &ref_map, base, pages);
    }

    #[test]
    fn stack_growth_respects_limit_and_guard() {
        let mut tree = VmaTree::new();
        let top = 0x7FFF_0000_u64;
        let stack = Vma {
            start: top - PAGE_SIZE,
            end: top,
            prot: VmaProt::from_bits(VmaProt::READ.bits() | VmaProt::WRITE.bits()),
            flags: VmaFlags::PRIVATE
                .union(VmaFlags::ANONYMOUS)
                .union(VmaFlags::GROWSDOWN),
            backing: VmaBacking::Anon,
        };
        assert!(tree.insert(stack).is_ok());
        assert_eq!(
            tree.find_stack_growth(top - 2 * PAGE_SIZE),
            Some((top - 2 * PAGE_SIZE, top - PAGE_SIZE))
        );
        assert_eq!(
            tree.find_stack_growth(top - STACK_MAX_SIZE - PAGE_SIZE),
            None
        );
    }
}
