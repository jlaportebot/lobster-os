//! Process virtual memory subsystem (K3b).
//!
//! Provides a Linux-ABI `Mm`, `BTreeMap`-backed `VmaTree`, unified page-fault
//! handler, range-based TLB-batched page table, `ldtr`/`sttr` user access, and
//! ELF64 `PT_INTERP` loader.

pub mod exec;
pub mod fault;
#[allow(clippy::module_inception)]
pub mod mm;
pub mod pgtable;
#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
pub mod space;
pub mod uaccess;
pub mod vma;

pub use exec::{build_auxv, parse_elf64, AuxvParams, ElfInfo, LoadSegment};
pub use fault::{classify_fault, FaultAction, FaultKind, FaultResult};
pub use mm::Mm;
pub use pgtable::{
    decode_leaf_pte, encode_leaf_pte, sync_icache_page, va_indices, PteFlags, TlbBatch,
};
pub use vma::{Vma, VmaBacking, VmaError, VmaFlags, VmaProt, VmaTree, PAGE_SIZE};
