/// LobsterOS Boot Entry — AArch64 bare metal on BCM2712 (Raspberry Pi 5)
///
/// The kernel is linked in the high half (linear map, PA + 0xFFFF_8000_0000_0000)
/// but loaded and entered at its physical address with the MMU off, at EL3
/// (bare QEMU), EL2 (Pi 5 firmware) or EL1 (KVM).
///
/// 1. Drop to EL1.
/// 2. Core 0 builds small static boot tables: an identity block for the switch,
///    the linear map and the device window.
/// 3. Turn on the MMU and caches, jump to the linked (high) address.
/// 4. Set VBAR, the stack and BSS, then call kernel_init(x0 = DTB, physical).
///
/// Everything up to the jump is position independent: adrp/add only, never
/// the address of a symbol from a literal pool.

    // Translation descriptor bits used by the boot tables.
    .equ DESC_TABLE,         0x3
    .equ DESC_NORMAL_BLOCK,  0x0040000000000701  // valid, AF, inner shareable, UXN
    .equ DESC_DEVICE_BLOCK,  0x0060000000000605  // valid, AF, outer shareable, Attr1, PXN, UXN
    // MAIR_EL1: Attr0 Normal write-back, Attr1 Device-nGnRnE, Attr2 Normal non-cacheable.
    .equ BOOT_MAIR,          0x4404FF
    // TCR_EL1: 48-bit both halves, 4 KiB granules, inner-shareable write-back walks, 40-bit PA.
    .equ BOOT_TCR,           0x00000002B5103510
    // SCTLR_EL1: M, C, I and SPAN are set; WXN and nTWI stay clear.
    .equ SCTLR_SET,          0x00801005
    .equ SCTLR_CLEAR,        0x10080000
    // Table slots (512 GiB each) in the upper half.
    .equ L0_LINEAR_SLOT,     256
    .equ L0_DEVICE_SLOT,     384
    // RAM the boot linear map covers: 16 GiB.
    .equ BOOT_RAM_BLOCKS,    16
    // Device GiB blocks the boot code and early Rust may touch: the QEMU
    // peripherals, the raspi4b peripherals and the SoC block with UART and GIC.
    .equ BOOT_DEV_QEMU,      1
    .equ BOOT_DEV_RASPI4,    3
    .equ BOOT_DEV_SOC,       65
    .equ PAGE_BYTES,         4096
    // The guard below each stack (linker.ld) and the size of a trap frame.
    .equ GUARD_BYTES,        4096
    .equ FRAME_BYTES,        272
    // Stack an IRQ or FIQ from EL1 must find free for its frame and handler.
    .equ IRQ_HEADROOM_BYTES, 8192
    .equ GIB_SHIFT,          30
    // Cores the linker script reserves stacks for (smp::CORE_COUNT).
    .equ CORE_COUNT,         4
    .equ PSTATE_EL1H_MASKED, 0x3C5
    .equ PSTATE_EL2H_MASKED, 0x3C9

// This core's number: Aff0 or Aff1 of MPIDR_EL1, whichever the board counts in
// (the other is zero). Rust: arch::cpu::core_id_of.
.macro CORE_ID reg
    mrs     \reg, MPIDR_EL1
    orr     \reg, \reg, \reg, lsr #8
    and     \reg, \reg, #0xFF
.endm

// Position-independent address of a symbol.
.macro PIC_ADDR reg, symbol
    adrp    \reg, \symbol
    add     \reg, \reg, :lo12:\symbol
.endm

    .section .text._boot, "ax"
    .global _boot
    .type _boot, function

_boot:
    msr     DAIFSet, #0xF         // Mask IRQ, FIQ, SError, Debug
    mov     x20, x0               // DTB physical address
    mov     x19, #0               // entry point: the boot core
    // Only core 0 boots; the others wait for secondary_entry.
    CORE_ID x8
    cbnz    x8, .Lpark
    b       .Ldrop_to_el1

.Lpark:
    wfe
    b       .Lpark

// Leave EL3 or EL2 for EL1h, continuing at .Lel1.
.Ldrop_to_el1:
    PIC_ADDR x9, exception_vector_table
    mrs     x8, CurrentEL
    lsr     x8, x8, #2
    mov     x23, x8               // remember entry EL (1=KVM, 2=FW, 3=bare TCG)
    cmp     x8, #1
    b.eq    .Lel1
    cmp     x8, #2
    b.eq    .Lfrom_el2
    cmp     x8, #3
    b.ne    .Lpark

    // EL3 (no firmware below us): non-secure, AArch64 lower levels, HVC on.
    msr     VBAR_EL3, x9
    mrs     x8, SCR_EL3
    orr     x8, x8, #(1 << 0)     // NS
    orr     x8, x8, #(1 << 8)     // HCE
    orr     x8, x8, #(1 << 10)    // RW
    msr     SCR_EL3, x8
    mov     x8, #PSTATE_EL2H_MASKED
    msr     SPSR_EL3, x8
    PIC_ADDR x8, .Lfrom_el2
    msr     ELR_EL3, x8
    eret

.Lfrom_el2:
    msr     VBAR_EL2, x9
    mov     x8, #(1 << 31)        // HCR_EL2.RW, no stage 2, no traps
    msr     HCR_EL2, x8
    msr     SCTLR_EL1, xzr
    mov     x8, #PSTATE_EL1H_MASKED
    msr     SPSR_EL2, x8
    PIC_ADDR x8, .Lel1
    msr     ELR_EL2, x8
    eret

.Lel1:
    msr     VBAR_EL1, x9          // physical vectors until the MMU is on
    mrs     x8, SCTLR_EL1
    bic     x8, x8, #(1 << 0)     // M
    bic     x8, x8, #(1 << 2)     // C
    bic     x8, x8, #(1 << 12)    // I
    msr     SCTLR_EL1, x8
    isb
    CORE_ID x21
    cbnz    x19, .Lmmu_on         // secondaries reuse core 0's boot tables
    bl      .Lbuild_boot_tables

.Lmmu_on:
    PIC_ADDR x0, __boot_l0_low
    PIC_ADDR x1, __boot_l0_high
    bl      .Lenable_mmu
    ldr     x8, =.Lhigh           // first use of a linked address
    br      x8

.Lhigh:
    ldr     x8, =exception_vector_table
    msr     VBAR_EL1, x8
    isb
    // Core N's stack top: __stack_start + (N + 1) * __stack_stride.
    ldr     x8, =__stack_start
    ldr     x9, =__stack_stride
    add     x10, x21, #1
    madd    x8, x9, x10, x8
    mov     sp, x8
    // This core's entry of __kstack_limits for CHECK_KERNEL_SP, until a
    // thread switch (sched::kstack) replaces it: the lowest SP an IRQ may
    // find and the span above it.
    ldr     x9, =__stack_stride
    sub     x9, x9, #GUARD_BYTES
    sub     x9, x9, #IRQ_HEADROOM_BYTES
    sub     x10, x8, x9
    ldr     x11, =__kstack_limits
    add     x11, x11, x21, lsl #4
    stp     x10, x9, [x11]
    mrs     x8, CPACR_EL1
    orr     x8, x8, #(3 << 20)    // FP/SIMD at EL0 and EL1
    msr     CPACR_EL1, x8
    isb
    cbnz    x19, .Lsecondary_high

    ldr     x8, =__boot_el
    str     x23, [x8]

    ldr     x8, =__bss_start
    ldr     x9, =__bss_end
.Lzero_bss:
    cmp     x8, x9
    b.hs    .Lbss_done
    str     xzr, [x8], #8
    b       .Lzero_bss
.Lbss_done:
    mov     x0, x20
    bl      kernel_init
.Lhang:
    wfe
    b       .Lhang

// Move to the kernel's final tables, then enter Rust.
.Lsecondary_high:
    ldr     x8, =KERNEL_ROOT_PHYS
    ldr     x0, [x8]
    ldr     x8, =RESERVED_ROOT_PHYS
    ldr     x22, [x8]
    mov     x1, x22
    ldr     x8, =__replace_ttbr1
    ldr     x9, =KERNEL_VMA_BASE
    sub     x8, x8, x9            // call it through the identity map
    blr     x8
    msr     TTBR0_EL1, x22
    isb
    tlbi    vmalle1is
    dsb     ish
    isb
    mov     x0, x21
    bl      secondary_core_init
    b       .Lhang

// Zero and fill the four boot tables (MMU off).
.Lbuild_boot_tables:
    PIC_ADDR x0, __boot_tables_start
    PIC_ADDR x1, __boot_tables_end
    mov     x2, x0
.Lzero_tables:
    str     xzr, [x2], #8
    cmp     x2, x1
    b.lo    .Lzero_tables

    PIC_ADDR x2, __boot_l0_low
    PIC_ADDR x3, __boot_l0_high
    PIC_ADDR x4, __boot_l1_ram
    PIC_ADDR x5, __boot_l1_device
    orr     x6, x4, #DESC_TABLE
    str     x6, [x2]                          // identity
    str     x6, [x3, #(L0_LINEAR_SLOT * 8)]   // linear map, same L1
    orr     x6, x5, #DESC_TABLE
    str     x6, [x3, #(L0_DEVICE_SLOT * 8)]

    ldr     x6, =DESC_NORMAL_BLOCK
    mov     x7, #0
.Lram_blocks:
    orr     x8, x6, x7, lsl #GIB_SHIFT
    str     x8, [x4, x7, lsl #3]
    add     x7, x7, #1
    cmp     x7, #BOOT_RAM_BLOCKS
    b.lo    .Lram_blocks

    ldr     x6, =DESC_DEVICE_BLOCK
.irp slot, BOOT_DEV_QEMU, BOOT_DEV_RASPI4, BOOT_DEV_SOC
    mov     x7, #\slot
    orr     x8, x6, x7, lsl #GIB_SHIFT
    str     x8, [x5, x7, lsl #3]
.endr

    // Written with the cache off: drop any stale line the walker could hit.
    dsb     sy
    mov     x2, x0
.Linvalidate_tables:
    dc      ivac, x2
    add     x2, x2, #64
    cmp     x2, x1
    b.lo    .Linvalidate_tables
    dsb     sy
    ret

// x0 = TTBR0, x1 = TTBR1. Turns on the MMU and both caches. Uses no stack.
.Lenable_mmu:
    ldr     x2, =BOOT_MAIR
    msr     MAIR_EL1, x2
    ldr     x2, =BOOT_TCR
    msr     TCR_EL1, x2
    msr     TTBR0_EL1, x0
    msr     TTBR1_EL1, x1
    dsb     sy
    isb
    tlbi    vmalle1
    ic      iallu
    dsb     nsh
    isb
    mrs     x2, SCTLR_EL1
    ldr     x3, =SCTLR_SET
    ldr     x4, =SCTLR_CLEAR
    orr     x2, x2, x3
    bic     x2, x2, x4
    msr     SCTLR_EL1, x2
    isb
    ret

// Replace TTBR1: x0 = new root, x1 = empty root. Must be called through its
// physical address while TTBR0 holds the boot identity map, because the new
// tables map this code with other block sizes (break before make).
    .global __replace_ttbr1
__replace_ttbr1:
    msr     TTBR1_EL1, x1
    isb
    tlbi    vmalle1is
    dsb     ish
    isb
    msr     TTBR1_EL1, x0
    isb
    ret

// Entry for cores 1-3 (PSCI CPU_ON with the physical address of this symbol).
// Coming in here, not the core number, is what skips the boot-core work.
    .global secondary_entry
    .type secondary_entry, function
secondary_entry:
    msr     DAIFSet, #0xF
    mov     x19, #1               // entry point: a secondary core
    CORE_ID x8
    cmp     x8, #CORE_COUNT
    b.hs    .Lpark                // no stack was reserved for it
    b       .Ldrop_to_el1

    .pushsection .boot_tables, "aw", %nobits
    .balign PAGE_BYTES
__boot_l0_low:    .skip PAGE_BYTES
__boot_l0_high:   .skip PAGE_BYTES
__boot_l1_ram:    .skip PAGE_BYTES
__boot_l1_device: .skip PAGE_BYTES
    .popsection

// What CHECK_KERNEL_SP compares SP with. In .data: core 0 fills its entry
// before it zeroes BSS.
    .pushsection .data.kstack_limits, "aw"
    .balign 16
    .global __kstack_limits
__kstack_limits:  .skip CORE_COUNT * 16
    .balign 8
    .global __boot_el
__boot_el:        .quad 0
    .popsection

// The empty TTBR0 root. Nothing writes it, so it lives with the constants.
    .pushsection .rodata.reserved_root, "a"
    .balign PAGE_BYTES
    .global __reserved_root
__reserved_root:  .skip PAGE_BYTES
    .popsection


// ============================================================
// Exception Vector Table (16 entries × 128 bytes each)
// ============================================================
    .balign 2048
    .global exception_vector_table
    .type exception_vector_table, function

exception_vector_table:
    // Current EL with SP0 (EL1t). The kernel now runs at EL1h, but keep real
    // handlers here in case any code path (or QEMU eret default) drops to EL1t —
    // or an IRQ lands while SPSel=0 during restore_context's SP_EL0 window.
    // The SP0 variants FIRST switch to the kernel SP bank so the handler
    // never pushes onto a user (possibly freed) stack.
    .balign 128
    b       .Lsync_el1_sp0

    .balign 128
    b       .Lirq_el1_sp0

    .balign 128
    b       .Lfiq_el1_sp0

    .balign 128
    b       .Lserror_el1_sp0

    // EL1 with SPn (SPx) — this is where kernel exceptions go
    .balign 128
    b       .Lsync_el1h         // Synchronous
    .balign 128
    b       .Lirq_el1h          // IRQ
    .balign 128
    b       .Lfiq_el1h          // FIQ
    .balign 128
    b       .Lserror_el1h       // SError

    // EL0 64-bit — for userspace (Phase 4)
    .balign 128
    b       .Lsync_el0_64
    .balign 128
    b       .Lirq_el0_64
    .balign 128
    b       .Lfiq_el0_64
    .balign 128
    b       .Lserror_el0_64

    // EL0 32-bit — not used
    .balign 128
    b       .Lexception_unexpected
    .balign 128
    b       .Lexception_unexpected
    .balign 128
    b       .Lexception_unexpected
    .balign 128
    b       .Lexception_unexpected


// ============================================================
// Exception Handlers
// ============================================================

// Save all general-purpose registers, call Rust handler, restore
// Frame layout: x0-x30 (31 × 8 = 248 bytes) + SP_EL0 (8 bytes) + 8 padding = 264
// But we allocate 272 for 16-byte alignment. SP_EL0 is at offset 248.
.macro SAVE_CONTEXT
    sub     sp, sp, #272        // 31 × 8 bytes (x0-x30) + 8 (SP_EL0) + 8 padding
    stp     x0, x1, [sp, #0]
    stp     x2, x3, [sp, #16]
    stp     x4, x5, [sp, #32]
    stp     x6, x7, [sp, #48]
    stp     x8, x9, [sp, #64]
    stp     x10, x11, [sp, #80]
    stp     x12, x13, [sp, #96]
    stp     x14, x15, [sp, #112]
    stp     x16, x17, [sp, #128]
    stp     x18, x19, [sp, #144]
    stp     x20, x21, [sp, #160]
    stp     x22, x23, [sp, #176]
    stp     x24, x25, [sp, #192]
    stp     x26, x27, [sp, #208]
    stp     x28, x29, [sp, #224]
    str     x30, [sp, #240]

    // Save SP_EL0 (user stack pointer) at offset 248
    mrs     x0, SP_EL0
    str     x0, [sp, #248]

    // Save special registers
    mrs     x0, SPSR_EL1
    mrs     x1, ELR_EL1
    // Persist ELR/SPSR in the frame (TrapFrame.elr @256, .spsr @264):
    // a handler that unmasks IRQs would let a
    // nested EL1 exception overwrites the live ELR_EL1/SPSR_EL1 —
    // RESTORE_CONTEXT must not depend on them surviving. (C7: this
    // also makes signal delivery's TrapFrame.elr/spsr writes real.)
    stp     x1, x0, [sp, #256]
    mrs     x2, ESR_EL1
    mrs     x3, FAR_EL1

    // Pass context pointer and exception info to Rust handler
    mov     x4, sp              // x4 = pointer to saved regs
    // x0 = SPSR, x1 = ELR, x2 = ESR, x3 = FAR, x4 = regs ptr
.endm

.macro RESTORE_CONTEXT
    // Close the IRQ window first: from here to eret, a nested exception
    // would clobber the live ELR_EL1/SPSR_EL1 again. The eret target's
    // DAIF comes from the restored SPSR, so masking does not leak into
    // the returned context.
    msr     DAIFSet, #0xF
    // Restore SP_EL0 (248), ELR (256), SPSR (264) from the frame so the
    // eret is immune to live-register clobbering by nested exceptions.
    ldp     x0, x1, [sp, #248]
    msr     SP_EL0, x0
    msr     ELR_EL1, x1
    ldr     x0, [sp, #264]
    msr     SPSR_EL1, x0

    // Restore GPRs
    ldp     x0, x1, [sp, #0]
    ldp     x2, x3, [sp, #16]
    ldp     x4, x5, [sp, #32]
    ldp     x6, x7, [sp, #48]
    ldp     x8, x9, [sp, #64]
    ldp     x10, x11, [sp, #80]
    ldp     x12, x13, [sp, #96]
    ldp     x14, x15, [sp, #112]
    ldp     x16, x17, [sp, #128]
    ldp     x18, x19, [sp, #144]
    ldp     x20, x21, [sp, #160]
    ldp     x22, x23, [sp, #176]
    ldp     x24, x25, [sp, #192]
    ldp     x26, x27, [sp, #208]
    ldp     x28, x29, [sp, #224]
    ldr     x30, [sp, #240]
    add     sp, sp, #272
.endm

// Free x0 and x1 before anything is stored: they go to thread registers the
// kernel has no other use for. TPIDRRO_EL0 is EL0-readable, so whoever takes
// them back clears it again.
.macro PARK_X0_X1
    msr     TPIDR_EL1, x0
    msr     TPIDRRO_EL0, x1
.endm

.macro UNPARK_X0_X1
    mrs     x1, TPIDRRO_EL0
    msr     TPIDRRO_EL0, xzr
    mrs     x0, TPIDR_EL1
.endm

// First thing on an IRQ or FIQ from EL1: make sure SP points into the running
// stack with headroom for the handler (__kstack_limits, one pair per core). If
// it does not (overflow, or SP gone wild), halt on the emergency stack.
.macro CHECK_KERNEL_SP
    PARK_X0_X1
    CORE_ID x0
    adrp    x1, __kstack_limits
    add     x1, x1, :lo12:__kstack_limits
    add     x1, x1, x0, lsl #4
    ldp     x0, x1, [x1]                  // lowest SP allowed, span above it
    sub     x0, sp, x0                    // wraps if SP is below it
    cmp     x0, x1
    b.hi    .Lbad_stack
    UNPARK_X0_X1
.endm

// With x0 and x1 parked: move to the top of this core's emergency stack,
// whatever SP says, and call \handler with the usual arguments and the SP that
// was found in x5. It never returns. A fault raised while reporting lands here
// again and reuses the stack, which the first report no longer needs.
.macro HALT_ON_EMERGENCY_STACK handler
    CORE_ID x0
    add     x0, x0, #1
    ldr     x1, =__emergency_stride
    mul     x0, x0, x1
    adrp    x1, __emergency_start
    add     x1, x1, :lo12:__emergency_start
    add     x1, x1, x0                    // top of this core's emergency stack
    mov     x0, sp
    mov     sp, x1
    str     x0, [sp, #-16]!               // the SP that was found
    UNPARK_X0_X1
    SAVE_CONTEXT
    ldr     x5, [sp, #FRAME_BYTES]
    bl      \handler
    b       .Lhang
.endm

.Lbad_stack:
    HALT_ON_EMERGENCY_STACK handle_bad_stack

// A synchronous exception from EL1 checks the kernel exception table first
// (for recoverable ldtr/sttr uaccess faults); anything else is fatal and
// halts on the emergency stack.
.Lsync_el1h:
    CHECK_KERNEL_SP
    SAVE_CONTEXT
    mrs     x0, ELR_EL1
    mrs     x1, ESR_EL1
    mrs     x2, FAR_EL1
    bl      try_handle_el1_sync
    cbz     x0, .Lsync_el1h_fatal
    str     x0, [sp, #256]
    RESTORE_CONTEXT
    eret
.Lsync_el1h_fatal:
    RESTORE_CONTEXT
    PARK_X0_X1
    HALT_ON_EMERGENCY_STACK handle_sync_exception

// SP0-slot entries: switch to the kernel stack bank (SPSel=1) BEFORE
// saving context, then join the shared EL1h handler path.
.Lsync_el1_sp0:
    msr     SPSel, #1
    b       .Lsync_el1h
.Lirq_el1_sp0:
    msr     SPSel, #1
    b       .Lirq_el1h
.Lfiq_el1_sp0:
    msr     SPSel, #1
    b       .Lfiq_el1h
.Lserror_el1_sp0:
    msr     SPSel, #1
    b       .Lserror_el1h

.macro SAVE_FP
    sub     sp, sp, #528
    stp     q0, q1, [sp, #0]
    stp     q2, q3, [sp, #32]
    stp     q4, q5, [sp, #64]
    stp     q6, q7, [sp, #96]
    stp     q8, q9, [sp, #128]
    stp     q10, q11, [sp, #160]
    stp     q12, q13, [sp, #192]
    stp     q14, q15, [sp, #224]
    stp     q16, q17, [sp, #256]
    stp     q18, q19, [sp, #288]
    stp     q20, q21, [sp, #320]
    stp     q22, q23, [sp, #352]
    stp     q24, q25, [sp, #384]
    stp     q26, q27, [sp, #416]
    stp     q28, q29, [sp, #448]
    stp     q30, q31, [sp, #480]
    mrs     x9, FPCR
    mrs     x10, FPSR
    add     x11, sp, #512
    stp     x9, x10, [x11]
.endm

.macro RESTORE_FP
    add     x11, sp, #512
    ldp     x9, x10, [x11]
    msr     FPCR, x9
    msr     FPSR, x10
    ldp     q0, q1, [sp, #0]
    ldp     q2, q3, [sp, #32]
    ldp     q4, q5, [sp, #64]
    ldp     q6, q7, [sp, #96]
    ldp     q8, q9, [sp, #128]
    ldp     q10, q11, [sp, #160]
    ldp     q12, q13, [sp, #192]
    ldp     q14, q15, [sp, #224]
    ldp     q16, q17, [sp, #256]
    ldp     q18, q19, [sp, #288]
    ldp     q20, q21, [sp, #320]
    ldp     q22, q23, [sp, #352]
    ldp     q24, q25, [sp, #384]
    ldp     q26, q27, [sp, #416]
    ldp     q28, q29, [sp, #448]
    ldp     q30, q31, [sp, #480]
    add     sp, sp, #528
.endm

.Lirq_el1h:
    CHECK_KERNEL_SP
    SAVE_CONTEXT
    SAVE_FP
    bl      handle_irq
    RESTORE_FP
    RESTORE_CONTEXT
    eret

.Lfiq_el1h:
    CHECK_KERNEL_SP
    SAVE_CONTEXT
    SAVE_FP
    bl      handle_fiq
    RESTORE_FP
    RESTORE_CONTEXT
    eret

.Lserror_el1h:
    PARK_X0_X1
    HALT_ON_EMERGENCY_STACK handle_serror

.Lsync_el0_64:
    SAVE_CONTEXT
    bl      handle_sync_exception_el0
    RESTORE_CONTEXT
    eret

// IRQ from EL0: the kernel is built with NEON, so ordinary Rust IRQ code
// would clobber the interrupted task's q0-q31/FPCR/FPSR. Snapshot them
// into a 528-byte area (== sched::FpSnapshot) BEFORE any Rust runs, and
// reload them afterwards. When the handler ends the slice it copies the
// snapshot into the task's FpContext (the reload then only feeds the
// kernel main loop, which never relies on vector registers across the
// call). x0-x4 hold the SAVE_CONTEXT arguments; the snapshot pointer
// goes in x5.
.Lirq_el0_64:
    SAVE_CONTEXT
    sub     sp, sp, #528
    stp     q0, q1, [sp, #0]
    stp     q2, q3, [sp, #32]
    stp     q4, q5, [sp, #64]
    stp     q6, q7, [sp, #96]
    stp     q8, q9, [sp, #128]
    stp     q10, q11, [sp, #160]
    stp     q12, q13, [sp, #192]
    stp     q14, q15, [sp, #224]
    stp     q16, q17, [sp, #256]
    stp     q18, q19, [sp, #288]
    stp     q20, q21, [sp, #320]
    stp     q22, q23, [sp, #352]
    stp     q24, q25, [sp, #384]
    stp     q26, q27, [sp, #416]
    stp     q28, q29, [sp, #448]
    stp     q30, q31, [sp, #480]
    mrs     x9, FPCR
    mrs     x10, FPSR
    add     x11, sp, #512
    stp     x9, x10, [x11]
    mov     x5, sp
    bl      handle_irq_el0
    add     x11, sp, #512
    ldp     x9, x10, [x11]
    msr     FPCR, x9
    msr     FPSR, x10
    ldp     q0, q1, [sp, #0]
    ldp     q2, q3, [sp, #32]
    ldp     q4, q5, [sp, #64]
    ldp     q6, q7, [sp, #96]
    ldp     q8, q9, [sp, #128]
    ldp     q10, q11, [sp, #160]
    ldp     q12, q13, [sp, #192]
    ldp     q14, q15, [sp, #224]
    ldp     q16, q17, [sp, #256]
    ldp     q18, q19, [sp, #288]
    ldp     q20, q21, [sp, #320]
    ldp     q22, q23, [sp, #352]
    ldp     q24, q25, [sp, #384]
    ldp     q26, q27, [sp, #416]
    ldp     q28, q29, [sp, #448]
    ldp     q30, q31, [sp, #480]
    add     sp, sp, #528
    RESTORE_CONTEXT
    eret

.Lfiq_el0_64:
    SAVE_CONTEXT
    bl      handle_fiq
    RESTORE_CONTEXT
    eret

.Lserror_el0_64:
    SAVE_CONTEXT
    add     x5, sp, #FRAME_BYTES
    bl      handle_serror
    b       .Lhang

.Lexception_unexpected:
    // Unexpected exception — hang with diagnostic
    mrs     x0, ESR_EL1
    mrs     x1, FAR_EL1
    wfe
    b       .Lexception_unexpected
