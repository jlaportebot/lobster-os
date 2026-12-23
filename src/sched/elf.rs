//! ELF loader for user-space processes
//!
//! Parses ELF64 binaries and loads them into a process's address space.
//! Supports static executables (ET_EXEC, ET_DYN) for AArch64.
//!
//! Memory layout for user processes:
//!   0x0000_0000_1000_0000  Code + data (loaded from ELF)
//!   0x0000_0000_2000_0000  Heap (grows up via brk/mmap)
//!   0x0000_0000_7F00_0000  User stack (grows down)
//!   0x0000_0000_8000_0000  End of user address space

use crate::memory::frame_alloc;
pub use crate::memory::process_vmem::map_user_page;
use crate::memory::{phys_to_virt, PhysAddr, PAGE_SIZE};
use crate::println;

/// User code region start (in TTBR0 space)
pub const USER_CODE_START: u64 = 0x0000_0000_1000_0000;

/// User heap start
pub const USER_HEAP_START: u64 = 0x0000_0000_2000_0000;

/// User stack start (grows downward from here)
pub const USER_STACK_TOP: u64 = 0x0000_0000_7F00_0000;
pub const USER_STACK_SIZE: u64 = 0x0010_0000; // 1MB

/// User address space limit
pub const USER_ADDR_LIMIT: u64 = 0x0000_0000_8000_0000;

/// ELF magic number
pub const ELF_MAGIC: u32 = 0x464C457F; // "\x7fELF"

/// ELF class (64-bit)
pub const ELFCLASS64: u8 = 2;

/// ELF data encoding (little-endian)
pub const ELFDATA2LSB: u8 = 1;

/// ELF machine type (AArch64)
pub const EM_AARCH64: u16 = 183;

/// ELF type
pub const ET_EXEC: u16 = 2;
pub const ET_DYN: u16 = 3;

/// ELF segment types
pub const PT_LOAD: u32 = 1;
pub const PT_DYNAMIC: u32 = 2;
pub const PT_INTERP: u32 = 3;

/// ELF segment flags
pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_R: u32 = 4;

/// ELF64 file header
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Elf64Ehdr {
    pub e_ident: [u8; 16],
    pub e_type: u16,
    pub e_machine: u16,
    pub e_version: u32,
    pub e_entry: u64,
    pub e_phoff: u64,
    pub e_shoff: u64,
    pub e_flags: u32,
    pub e_ehsize: u16,
    pub e_phentsize: u16,
    pub e_phnum: u16,
    pub e_shentsize: u16,
    pub e_shnum: u16,
    pub e_shstrndx: u16,
}

/// ELF64 program header
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Elf64Phdr {
    pub p_type: u32,
    pub p_flags: u32,
    pub p_offset: u64,
    pub p_vaddr: u64,
    pub p_paddr: u64,
    pub p_filesz: u64,
    pub p_memsz: u64,
    pub p_align: u64,
}

/// Result of loading an ELF binary
#[derive(Debug)]
pub struct LoadResult {
    /// Entry point virtual address
    pub entry_point: u64,
    /// TTBR0 physical address (page table root)
    pub ttbr0_phys: u64,
    /// Highest loaded address (for brk base)
    pub brk_base: u64,
}

/// Check if an ELF binary has a PT_DYNAMIC segment (i.e., is dynamically linked).
pub fn is_dynamic(elf_data: &[u8]) -> bool {
    if elf_data.len() < core::mem::size_of::<Elf64Ehdr>() {
        return false;
    }
    let ehdr = unsafe { &*(elf_data.as_ptr() as *const Elf64Ehdr) };

    for i in 0..ehdr.e_phnum as usize {
        let phdr_off = ehdr.e_phoff as usize + i * ehdr.e_phentsize as usize;
        if phdr_off + core::mem::size_of::<Elf64Phdr>() > elf_data.len() {
            break;
        }
        let phdr = unsafe { &*(elf_data.as_ptr().add(phdr_off) as *const Elf64Phdr) };
        if phdr.p_type == PT_DYNAMIC {
            return true;
        }
    }
    false
}

/// Determine the load base for a loaded ELF.
///
/// For ET_EXEC (type 2), load_base = 0 (absolute addresses).
/// For ET_DYN / PIE (type 3), load_base = USER_CODE_START (relocated).
pub fn load_base_for(elf_data: &[u8]) -> u64 {
    if elf_data.len() < core::mem::size_of::<Elf64Ehdr>() {
        return 0;
    }
    let ehdr = unsafe { &*(elf_data.as_ptr() as *const Elf64Ehdr) };
    if ehdr.e_type == ET_DYN {
        USER_CODE_START
    } else {
        0
    }
}

/// Verify the ELF header is valid for AArch64
pub fn verify_header(ehdr: &Elf64Ehdr) -> bool {
    // Check magic
    let magic = u32::from_le_bytes([
        ehdr.e_ident[0],
        ehdr.e_ident[1],
        ehdr.e_ident[2],
        ehdr.e_ident[3],
    ]);
    if magic != ELF_MAGIC {
        println!("[elf] Bad magic: {:#010x}", magic);
        return false;
    }

    // Check class (64-bit)
    if ehdr.e_ident[4] != ELFCLASS64 {
        println!("[elf] Not 64-bit ELF (class={})", ehdr.e_ident[4]);
        return false;
    }

    // Check endianness
    if ehdr.e_ident[5] != ELFDATA2LSB {
        println!("[elf] Not little-endian (data={})", ehdr.e_ident[5]);
        return false;
    }

    // Check machine
    if ehdr.e_machine != EM_AARCH64 {
        println!("[elf] Not AArch64 (machine={})", ehdr.e_machine);
        return false;
    }

    // Check type
    if ehdr.e_type != ET_EXEC && ehdr.e_type != ET_DYN {
        println!("[elf] Not executable (type={})", ehdr.e_type);
        return false;
    }

    true
}

use crate::memory::process_vmem::{PTE_USER_RO, PTE_USER_RW, PTE_USER_RWX, PTE_USER_RX};

/// AP[2]: the page is read-only for every level.
const PTE_READ_ONLY_BIT: u64 = 1 << 7;
/// Output-address bits of a page descriptor.
const USER_PTE_ADDR_MASK: u64 = 0x0000_FFFF_FFFF_F000;

/// Page protection that satisfies two segments sharing one page: writable if
/// either is, executable if either is.
fn merge_page_flags(existing: u64, wanted: u64) -> u64 {
    let writable = |f: u64| f & PTE_READ_ONLY_BIT == 0;
    let executable = |f: u64| f & crate::memory::mmu::PTE_UXN == 0;
    let write = writable(existing) || writable(wanted);
    let exec = executable(existing) || executable(wanted);
    match (write, exec) {
        (true, true) => PTE_USER_RWX,
        (true, false) => PTE_USER_RW,
        (false, true) => PTE_USER_RX,
        (false, false) => PTE_USER_RO,
    }
}

/// Frame and flags for the page at `va` of a segment. A segment that starts
/// inside a page the previous segment ended in (a code/rodata segment
/// followed by .data in the same page) must share that frame, otherwise the
/// earlier segment's bytes (strings in .rodata) would be replaced by zeros.
/// The flag says the frame already holds data.
fn segment_frame(ttbr0: u64, va: u64, flags: u64) -> Result<(PhysAddr, u64, bool), &'static str> {
    // SAFETY: `ttbr0` is the root of the tree being built by the caller.
    let existing = unsafe { crate::memory::process_vmem::get_user_pte(ttbr0, va) };
    if let Some(pte) = existing.filter(|p| p & crate::memory::vmem::PTE_VALID != 0) {
        let pa = pte & USER_PTE_ADDR_MASK;
        return Ok((PhysAddr::new(pa), merge_page_flags(pte, flags), true));
    }
    let frame = frame_alloc::allocate_frame().ok_or("Out of frames for ELF loading")?;
    Ok((frame, flags, false))
}

/// Allocate a user-space page table root (kernel descriptors included).
fn alloc_user_page_table() -> Option<PhysAddr> {
    crate::memory::aspace::new_user_root().map(PhysAddr::new)
}

/// Load an ELF binary from a byte slice into a new address space
///
/// Returns the entry point and TTBR0 for the new process.
pub fn load_elf(elf_data: &[u8]) -> Result<LoadResult, &'static str> {
    if elf_data.len() < core::mem::size_of::<Elf64Ehdr>() {
        return Err("ELF data too small for header");
    }

    // Parse the ELF header
    let ehdr = unsafe { &*(elf_data.as_ptr() as *const Elf64Ehdr) };

    if !verify_header(ehdr) {
        return Err("Invalid ELF header");
    }

    println!("[elf] Valid ELF64 AArch64 executable");
    println!("[elf] Entry point: {:#018x}", ehdr.e_entry);
    println!(
        "[elf] Program headers: {} (offset={:#x}, size={})",
        ehdr.e_phnum, ehdr.e_phoff, ehdr.e_phentsize
    );

    // Allocate a user page table
    let ttbr0 = alloc_user_page_table().ok_or("Failed to allocate user page table")?;
    println!("[elf] User TTBR0: {:#010x}", ttbr0.0);

    let mut highest_addr: u64 = 0;

    // Load each PT_LOAD segment
    for i in 0..ehdr.e_phnum as usize {
        let phdr_offset = ehdr.e_phoff as usize + i * ehdr.e_phentsize as usize;
        if phdr_offset + core::mem::size_of::<Elf64Phdr>() > elf_data.len() {
            println!("[elf] Program header {} out of bounds", i);
            continue;
        }

        let phdr = unsafe { &*(elf_data.as_ptr().add(phdr_offset) as *const Elf64Phdr) };

        if phdr.p_type != PT_LOAD {
            continue;
        }

        println!(
            "[elf] LOAD segment {}: vaddr={:#018x} filesz={:#x} memsz={:#x} flags={:#x}",
            i, phdr.p_vaddr, phdr.p_filesz, phdr.p_memsz, phdr.p_flags
        );

        if phdr.p_vaddr < USER_CODE_START || phdr.p_vaddr >= USER_ADDR_LIMIT {
            println!("[elf] Segment VA {:#018x} out of user range!", phdr.p_vaddr);
            return Err("Segment VA out of user address range");
        }

        // Determine page flags
        let flags = if phdr.p_flags & (PF_X | PF_W) == (PF_X | PF_W) {
            PTE_USER_RWX
        } else if phdr.p_flags & PF_X != 0 {
            PTE_USER_RX
        } else if phdr.p_flags & PF_W != 0 {
            PTE_USER_RW
        } else {
            PTE_USER_RO
        };

        // Map and populate the segment
        let segment_end = phdr.p_vaddr + phdr.p_memsz;
        let va_start = phdr.p_vaddr & !(PAGE_SIZE - 1);
        let va_end = (segment_end + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);

        let mut va = va_start;
        let mut file_offset = phdr.p_offset;

        while va < va_end {
            let (frame, page_flags, is_shared_page) = segment_frame(ttbr0.0, va, flags)?;

            unsafe {
                map_user_page(ttbr0.0, va, frame.0, page_flags);
            }

            // Copy data from ELF file into the page
            let page_virt = phys_to_virt(PhysAddr::new(frame.0)).0;
            let page_ptr = page_virt as *mut u8;

            // Zero a fresh page (for BSS); a page shared with the previous
            // segment already holds that segment's bytes.
            if !is_shared_page {
                unsafe {
                    for b in 0..PAGE_SIZE as usize {
                        core::ptr::write_volatile(page_ptr.add(b), 0);
                    }
                }
            }

            // Copy file data into this page.
            // NOTE: when p_vaddr is not page-aligned, `va` starts BELOW
            // p_vaddr — handle with signed offsets so the first page
            // copies from the correct file offset (and unaligned vaddr
            // segments load correctly).
            let vaddr_delta = (va as i64) - (phdr.p_vaddr as i64);
            let seg_start_in_page = if vaddr_delta >= 0 {
                // Page fully inside the segment — copy to page start.
                0
            } else {
                // First page holds the segment start at (p_vaddr - va).
                (phdr.p_vaddr - va) as usize
            };
            let page_offset = if vaddr_delta >= 0 {
                vaddr_delta as usize
            } else {
                0
            };
            let copy_start = file_offset as usize;
            let copy_in_page = if page_offset < phdr.p_filesz as usize {
                let remaining = phdr.p_filesz as usize - page_offset;
                let avail = (PAGE_SIZE as usize).saturating_sub(seg_start_in_page);
                let n = remaining.min(avail);
                if copy_start + n <= elf_data.len() {
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            elf_data.as_ptr().add(copy_start),
                            page_ptr.add(seg_start_in_page),
                            n,
                        );
                    }
                    n
                } else {
                    0
                }
            } else {
                0
            };

            // The page was written through the data cache; make it fetchable.
            unsafe {
                crate::memory::cache::sync_icache_range(page_virt as usize, PAGE_SIZE as usize)
            };

            file_offset += copy_in_page as u64;
            va += PAGE_SIZE;
        }

        if segment_end > highest_addr {
            highest_addr = segment_end;
        }
    }

    // Map the user stack
    let stack_base = USER_STACK_TOP - USER_STACK_SIZE;
    for page_off in (0..USER_STACK_SIZE).step_by(PAGE_SIZE as usize) {
        let va = stack_base + page_off as u64;
        let frame = frame_alloc::allocate_frame().ok_or("Out of frames for user stack")?;
        unsafe {
            map_user_page(ttbr0.0, va, frame.0, PTE_USER_RW);
        }
    }
    println!(
        "[elf] User stack mapped: {:#018x}..{:#018x}",
        stack_base, USER_STACK_TOP
    );

    // Align brk_base to page boundary
    let brk_base = (highest_addr + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);

    println!(
        "[elf] Load complete! entry={:#018x} ttbr0={:#010x} brk={:#018x}",
        ehdr.e_entry, ttbr0.0, brk_base
    );

    Ok(LoadResult {
        entry_point: ehdr.e_entry,
        ttbr0_phys: ttbr0.0,
        brk_base,
    })
}

/// Build a simple "hello world" user program as a static byte array
///
/// This creates a tiny ELF binary that writes "Hello from EL0!\n" to UART
/// via the write syscall. Used for testing EL0 transitions without
/// needing an external toolchain or heap allocation.
pub fn build_hello_elf() -> &'static [u8] {
    // Minimal AArch64 code:
    //   mov x8, #1      (SYS_WRITE)
    //   mov x0, #1      (stdout)
    //   adr x1, msg     (buffer pointer)
    //   mov x2, #16     (length)
    //   svc #0          (syscall)
    //   mov x8, #0      (SYS_EXIT)
    //   mov x0, #0      (exit code 0)
    //   svc #0          (syscall)
    // msg: .ascii "Hello from EL0!\n\0"
    //
    // We pre-construct a minimal ELF binary as a static array.
    // This avoids needing alloc::vec::Vec in a no_std kernel.

    // Hand-crafted ELF64 header + program header + AArch64 code + "Hello from EL0!\n"
    // Total size: 64 (ehdr) + 56 (phdr) + 32 (code) + 17 (msg) = 169 bytes
    static ELF: &[u8] = &[
        // === ELF Header (64 bytes) ===
        0x7f, 0x45, 0x4c, 0x46, // e_ident[0..4]: magic
        0x02, 0x01, 0x01, 0x00, // class=64, data=LE, version=1, osabi=0
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // padding
        0x02, 0x00, // e_type = ET_EXEC
        0xb7, 0x00, // e_machine = EM_AARCH64 (183)
        0x01, 0x00, 0x00, 0x00, // e_version = 1
        0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, // e_entry = 0x10000000
        0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // e_phoff = 64
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // e_shoff = 0
        0x00, 0x00, 0x00, 0x00, // e_flags = 0
        0x40, 0x00, // e_ehsize = 64
        0x38, 0x00, // e_phentsize = 56
        0x01, 0x00, // e_phnum = 1
        0x00, 0x00, // e_shentsize = 0
        0x00, 0x00, // e_shnum = 0
        0x00, 0x00, // e_shstrndx = 0
        // === Program Header (56 bytes) ===
        0x01, 0x00, 0x00, 0x00, // p_type = PT_LOAD
        0x05, 0x00, 0x00, 0x00, // p_flags = PF_R | PF_X
        0x78, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // p_offset = 120
        0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, // p_vaddr = 0x10000000
        0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, // p_paddr = 0x10000000
        0x31, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // p_filesz = 49
        0x31, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // p_memsz = 49
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, // p_align = 0x10000
        // === Code (32 bytes = 8 instructions) ===
        0x28, 0x00, 0x80, 0xD2, // mov x8, #1
        0x20, 0x00, 0x80, 0xD2, // mov x0, #1
        0xC1, 0x00, 0x00, 0x10, // adr x1, +24 (address of msg at 0x10000020)
        0x02, 0x02, 0x80, 0xD2, // mov x2, #16
        0x01, 0x00, 0x00, 0xD4, // svc #0
        0x08, 0x00, 0x80, 0xD2, // mov x8, #0
        0x00, 0x00, 0x80, 0xD2, // mov x0, #0
        0x01, 0x00, 0x00, 0xD4, // svc #0
        // === Message (17 bytes) ===
        0x48, 0x65, 0x6c, 0x6c, 0x6f, 0x20, 0x66, 0x72, // "Hello fr"
        0x6f, 0x6d, 0x20, 0x45, 0x4c, 0x30, 0x21, 0x0a, // "om EL0!\n"
        0x00, // null terminator
    ];

    ELF
}

/// Build a hello-world ELF binary into a provided mutable slice
/// Returns the number of bytes written.
pub fn build_hello_elf_into(buf: &mut [u8]) -> usize {
    // Code: AArch64 instructions
    let code: [u32; 8] = [
        0xD2800028, // mov x8, #1       (SYS_WRITE)
        0xD2800020, // mov x0, #1       (stdout fd)
        0x100000C1, // adr x1, msg     (PC+24 → address of string at 0x10000020)
        0xD2800202, // mov x2, #16      (length)
        0xD4000001, // svc #0
        0xD2800008, // mov x8, #0       (SYS_EXIT)
        0xD2800000, // mov x0, #0       (exit(0))
        0xD4000001, // svc #0
    ];

    let msg = b"Hello from EL0!\n\0";

    let ehdr_size = core::mem::size_of::<Elf64Ehdr>();
    let phdr_size = core::mem::size_of::<Elf64Phdr>();
    let load_offset = ehdr_size + phdr_size;
    let code_size = code.len() * 4;
    let total = load_offset + code_size + msg.len();

    if buf.len() < total {
        return 0;
    }

    // Build ELF header
    let mut ehdr = Elf64Ehdr {
        e_ident: [0; 16],
        e_type: ET_EXEC,
        e_machine: EM_AARCH64,
        e_version: 1,
        e_entry: USER_CODE_START,
        e_phoff: ehdr_size as u64,
        e_shoff: 0,
        e_flags: 0,
        e_ehsize: ehdr_size as u16,
        e_phentsize: phdr_size as u16,
        e_phnum: 1,
        e_shentsize: 0,
        e_shnum: 0,
        e_shstrndx: 0,
    };
    ehdr.e_ident[0] = 0x7f;
    ehdr.e_ident[1] = b'E';
    ehdr.e_ident[2] = b'L';
    ehdr.e_ident[3] = b'F';
    ehdr.e_ident[4] = ELFCLASS64;
    ehdr.e_ident[5] = ELFDATA2LSB;
    ehdr.e_ident[6] = 1;

    // Program header
    let phdr = Elf64Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R | PF_X,
        p_offset: load_offset as u64,
        p_vaddr: USER_CODE_START,
        p_paddr: USER_CODE_START,
        p_filesz: (code_size + msg.len()) as u64,
        p_memsz: (code_size + msg.len()) as u64,
        p_align: PAGE_SIZE,
    };

    // Write ELF header
    unsafe {
        let ehdr_bytes =
            core::slice::from_raw_parts(&ehdr as *const Elf64Ehdr as *const u8, ehdr_size);
        buf[..ehdr_size].copy_from_slice(ehdr_bytes);
    }

    // Write program header
    unsafe {
        let phdr_bytes =
            core::slice::from_raw_parts(&phdr as *const Elf64Phdr as *const u8, phdr_size);
        buf[ehdr_size..load_offset].copy_from_slice(phdr_bytes);
    }

    // Write code
    let code_bytes = unsafe { core::slice::from_raw_parts(code.as_ptr() as *const u8, code_size) };
    buf[load_offset..load_offset + code_size].copy_from_slice(code_bytes);

    // Write message
    buf[load_offset + code_size..total].copy_from_slice(msg);

    total
}

#[cfg(test)]
mod page_share_tests {
    use super::*;

    #[test]
    fn code_then_data_in_one_page_becomes_writable_and_executable() {
        assert_eq!(merge_page_flags(PTE_USER_RX, PTE_USER_RW), PTE_USER_RWX);
    }

    #[test]
    fn rodata_then_data_becomes_writable_not_executable() {
        assert_eq!(merge_page_flags(PTE_USER_RO, PTE_USER_RW), PTE_USER_RW);
    }

    #[test]
    fn identical_flags_are_unchanged() {
        assert_eq!(merge_page_flags(PTE_USER_RX, PTE_USER_RX), PTE_USER_RX);
        assert_eq!(merge_page_flags(PTE_USER_RO, PTE_USER_RO), PTE_USER_RO);
    }
}
