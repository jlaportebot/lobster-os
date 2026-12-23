//! What the translation tables really map, for the `vmmap` shell command.

use super::kmap::{PXN, READ_ONLY, UXN};
use super::paging::{self, TableMem};
use alloc::{format, string::String, vec::Vec};

/// AP[1]: the page is accessible from EL0.
const EL0_ACCESS: u64 = 1 << 6;

/// Access rights of a mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Perms {
    /// Writable.
    pub write: bool,
    /// Executable at EL1.
    pub exec: bool,
    /// Accessible from EL0.
    pub user: bool,
    /// Executable at EL0.
    pub user_exec: bool,
}

impl Perms {
    fn of(descriptor: u64) -> Self {
        let user = descriptor & EL0_ACCESS != 0;
        Perms {
            write: descriptor & READ_ONLY == 0,
            exec: descriptor & PXN == 0,
            user,
            user_exec: user && descriptor & UXN == 0,
        }
    }

    /// Writable and executable at the same level.
    pub fn write_exec(self) -> bool {
        self.write && (self.exec || self.user_exec)
    }
}

/// Adjacent mappings with the same rights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    /// First address, counted from the start of the root's half.
    pub start: u64,
    /// One past the last address.
    pub end: u64,
    /// Rights of every page in the range.
    pub perms: Perms,
}

/// The mappings under `root`, merged, in address order.
pub fn ranges<M: TableMem>(mem: &mut M, root: u64) -> Vec<Range> {
    let mut found: Vec<Range> = Vec::new();
    paging::update_leaves(mem, root, &mut |va, descriptor, level| {
        let end = va + paging::level_size(level);
        let perms = Perms::of(descriptor);
        match found.last_mut() {
            Some(last) if last.end == va && last.perms == perms => last.end = end,
            _ => found.push(Range {
                start: va,
                end,
                perms,
            }),
        }
        descriptor
    });
    found
}

/// Start of the kernel half of the address space.
const KERNEL_HALF: u64 = 0xFFFF_0000_0000_0000;

/// One line per range, its addresses offset by `base`.
fn describe(found: &[Range], base: u64) -> String {
    let flag = |on: bool, letter: char| if on { letter } else { '-' };
    found
        .iter()
        .map(|r| {
            format!(
                "  {:#018x}-{:#018x} r{}{}{}\r\n",
                base + r.start,
                base + r.end,
                flag(r.perms.write, 'w'),
                flag(r.perms.exec || r.perms.user_exec, 'x'),
                if r.perms.user { " user" } else { "" },
            )
        })
        .collect()
}

/// Writable and executable ranges among `found`.
fn write_exec_count(found: &[Range]) -> usize {
    found.iter().filter(|r| r.perms.write_exec()).count()
}

/// The kernel's ranges, what every loaded or live process root holds, and the
/// two totals that must be zero.
#[cfg(target_arch = "aarch64")]
pub fn report() -> String {
    let kernel = ranges(&mut super::mmu::KernelPool, super::mmu::kernel_root_phys());
    let mut out = format!("TTBR1 (kernel)\r\n{}", describe(&kernel, KERNEL_HALF));
    let mut write_exec = write_exec_count(&kernel);
    let mut kernel_entries = 0;
    for (owner, root) in low_half_roots() {
        let found = ranges(&mut super::aspace::KernelTables, root);
        write_exec += write_exec_count(&found);
        let ours = found.iter().filter(|r| !r.perms.user).count();
        kernel_entries += ours;
        out += &format!(
            "TTBR0 {owner} root={root:#x}: {} ranges, {ours} kernel\r\n",
            found.len()
        );
        out += &describe(&found, 0);
    }
    out += &format!(
        "vmmap: writable+executable kernel={} total={write_exec}, TTBR0 kernel entries={kernel_entries}\r\n",
        write_exec_count(&kernel)
    );
    out
}

/// The root loaded in TTBR0 now, then the root of every live process.
#[cfg(target_arch = "aarch64")]
fn low_half_roots() -> Vec<(String, u64)> {
    let mut roots = Vec::new();
    roots.push((String::from("loaded"), super::aspace::loaded_root()));
    // SAFETY: the table is read by value from the running kernel thread.
    let tasks = unsafe { &*core::ptr::addr_of!(crate::sched::TASK_TABLE) };
    for task in tasks.iter().flatten() {
        if task.ttbr0_phys != 0 {
            roots.push((format!("pid {}", task.pid), task.ttbr0_phys));
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::kmap::{KERNEL_DATA, KERNEL_TEXT};
    use crate::memory::paging::model::Model;

    #[test]
    fn adjacent_pages_with_equal_rights_merge_and_others_do_not() {
        let mut m = Model::new();
        let root = m.root();
        for (va, attrs) in [(0x1000, KERNEL_TEXT), (0x2000, KERNEL_TEXT)] {
            paging::set_page(&mut m, root, va, va | attrs).unwrap();
        }
        paging::set_page(&mut m, root, 0x3000, 0x3000 | KERNEL_DATA).unwrap();
        paging::set_page(&mut m, root, 0x5000, 0x5000 | KERNEL_DATA).unwrap();
        let spans: Vec<(u64, u64)> = ranges(&mut m, root)
            .iter()
            .map(|r| (r.start, r.end))
            .collect();
        assert_eq!(
            spans,
            vec![(0x1000, 0x3000), (0x3000, 0x4000), (0x5000, 0x6000)]
        );
    }

    #[test]
    fn a_writable_executable_page_is_recognised() {
        let writable_code = KERNEL_TEXT & !READ_ONLY;
        assert!(Perms::of(writable_code).write_exec());
        assert!(!Perms::of(KERNEL_TEXT).write_exec());
        assert!(!Perms::of(KERNEL_DATA).write_exec());
    }
}
