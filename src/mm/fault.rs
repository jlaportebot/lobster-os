//! Unified page-fault classification and dispatch for EL0 aborts and `uaccess`.

use crate::mm::mm::Mm;
use crate::mm::vma::{VmaBacking, VmaProt, PAGE_MASK, PAGE_SIZE};

/// Maximum number of cached file pages mapped eagerly around a read fault.
pub const FILE_READAHEAD_PAGES: usize = 16;

/// Type of memory access that triggered a page fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    Read,
    Write,
    Exec,
}

/// Outcome returned by the fault handler to the trap / `uaccess` path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultResult {
    Handled,
    SigSegvMapErr,
    SigSegvAccErr,
    SigBus,
}

/// Action decided by the pure fault classifier before physical frame allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultAction {
    /// Map the shared zero page read-only.
    MapZeroRead,
    /// Allocate a fresh zeroed frame and map RW.
    MapAnonWrite,
    /// Resolve a COW fault by copying (or promoting in-place if refcount == 1).
    CopyOnWrite,
    /// Map cached file page read-only (with optional read-ahead).
    MapFileRead { inode: u64, file_off: u64 },
    /// Map cached file page RW and mark dirty on write.
    MapFileSharedWrite { inode: u64, file_off: u64 },
    /// Grow the stack VMA down to `new_start` and map a zeroed frame RW.
    GrowStack { new_start: u64 },
    /// Terminate with SIGSEGV (SEGV_MAPERR).
    SegvMapErr,
    /// Terminate with SIGSEGV (SEGV_ACCERR).
    SegvAccErr,
    /// Terminate with SIGBUS (beyond file EOF).
    BusError,
}

fn allows_access(prot: VmaProt, kind: FaultKind) -> bool {
    match kind {
        FaultKind::Read => prot.is_read(),
        FaultKind::Write => prot.is_write(),
        FaultKind::Exec => prot.is_exec(),
    }
}

/// Classify a page fault against `mm.vmas` without touching hardware tables.
pub fn classify_fault(mm: &Mm, addr: u64, kind: FaultKind, is_cow_present: bool) -> FaultAction {
    let page_addr = addr & !PAGE_MASK;
    let vma = match mm.vmas.find(page_addr) {
        Some(v) => v,
        None => {
            if let Some((new_start, _)) = mm.vmas.find_stack_growth(page_addr) {
                return FaultAction::GrowStack { new_start };
            }
            return FaultAction::SegvMapErr;
        }
    };
    if !allows_access(vma.prot, kind) {
        return FaultAction::SegvAccErr;
    }
    if is_cow_present && kind == FaultKind::Write {
        return FaultAction::CopyOnWrite;
    }
    match vma.backing {
        VmaBacking::Anon => {
            if kind == FaultKind::Write {
                FaultAction::MapAnonWrite
            } else {
                FaultAction::MapZeroRead
            }
        }
        VmaBacking::File {
            inode,
            offset,
            file_size,
        } => {
            let file_off = offset.saturating_add(page_addr - vma.start);
            if file_off >= file_size.saturating_add(PAGE_SIZE - 1) && file_off >= file_size {
                return FaultAction::BusError;
            }
            if vma.flags.is_shared() && kind == FaultKind::Write {
                FaultAction::MapFileSharedWrite { inode, file_off }
            } else if kind == FaultKind::Write {
                FaultAction::CopyOnWrite
            } else {
                FaultAction::MapFileRead { inode, file_off }
            }
        }
    }
}

/// Map a classified [`FaultAction`] to its high-level [`FaultResult`].
pub const fn action_result(action: FaultAction) -> FaultResult {
    match action {
        FaultAction::SegvMapErr => FaultResult::SigSegvMapErr,
        FaultAction::SegvAccErr => FaultResult::SigSegvAccErr,
        FaultAction::BusError => FaultResult::SigBus,
        _ => FaultResult::Handled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mm::vma::{Vma, VmaFlags};

    fn make_mm() -> Mm {
        Mm::new_randomized(0x1000, 1, 0)
    }

    #[test]
    fn unmapped_returns_segv_maperr() {
        let mm = make_mm();
        assert_eq!(
            classify_fault(&mm, 0x5000, FaultKind::Read, false),
            FaultAction::SegvMapErr
        );
    }

    #[test]
    fn anon_read_maps_zero_and_write_allocates() {
        let mut mm = make_mm();
        let vma = Vma {
            start: 0x2_0000,
            end: 0x2_2000,
            prot: VmaProt::from_bits(VmaProt::READ.bits() | VmaProt::WRITE.bits()),
            flags: VmaFlags::PRIVATE.union(VmaFlags::ANONYMOUS),
            backing: VmaBacking::Anon,
        };
        assert!(mm.vmas.insert(vma).is_ok());
        assert_eq!(
            classify_fault(&mm, 0x2_0100, FaultKind::Read, false),
            FaultAction::MapZeroRead
        );
        assert_eq!(
            classify_fault(&mm, 0x2_0100, FaultKind::Write, false),
            FaultAction::MapAnonWrite
        );
        assert_eq!(
            classify_fault(&mm, 0x2_0100, FaultKind::Exec, false),
            FaultAction::SegvAccErr
        );
    }

    #[test]
    fn file_past_eof_returns_sigbus() {
        let mut mm = make_mm();
        let vma = Vma {
            start: 0x3_0000,
            end: 0x3_4000,
            prot: VmaProt::READ,
            flags: VmaFlags::PRIVATE,
            backing: VmaBacking::File {
                inode: 7,
                offset: 0,
                file_size: PAGE_SIZE,
            },
        };
        assert!(mm.vmas.insert(vma).is_ok());
        assert_eq!(
            classify_fault(&mm, 0x3_0000, FaultKind::Read, false),
            FaultAction::MapFileRead {
                inode: 7,
                file_off: 0
            }
        );
        assert_eq!(
            classify_fault(&mm, 0x3_2000, FaultKind::Read, false),
            FaultAction::BusError
        );
    }
}
