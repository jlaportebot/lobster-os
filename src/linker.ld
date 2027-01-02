ENTRY(_boot)

/* The kernel is linked in the linear map (PA + KERNEL_VMA_BASE) and loaded at
 * PA 0x80000, so kernel8.img stays a flat image. */
KERNEL_VMA_BASE = 0xFFFF800000000000;
KERNEL_LOAD_PA = 0x80000;

PHDRS
{
  text    PT_LOAD FLAGS(5);  /* RX */
  rodata  PT_LOAD FLAGS(4);  /* R */
  data    PT_LOAD FLAGS(6);  /* RW */
}

SECTIONS
{
  . = KERNEL_VMA_BASE + KERNEL_LOAD_PA;

  .text : AT(ADDR(.text) - KERNEL_VMA_BASE) {
    __text_start = .;
    KEEP(*(.text._boot))
    *(.text .text.*)
  } :text
  . = ALIGN(4096);
  __text_end = .;

  .rodata : AT(ADDR(.rodata) - KERNEL_VMA_BASE) ALIGN(4096) {
    __rodata_start = .;
    *(.rodata .rodata.*)
    *(.data.rel.ro .data.rel.ro.*)
    *(.got .got.*)
    . = ALIGN(8);
    __extable_start = .;
    KEEP(*(.extable .extable.*))
    __extable_end = .;
  } :rodata
  . = ALIGN(4096);
  __rodata_end = .;

  .data : AT(ADDR(.data) - KERNEL_VMA_BASE) ALIGN(4096) {
    *(.data .data.*)
  } :data

  .bss : AT(ADDR(.bss) - KERNEL_VMA_BASE) ALIGN(4096) {
    __bss_start = .;
    *(.bss .bss.*)
    *(COMMON)
    . = ALIGN(8);
    __bss_end = .;
  } :data

  /* The boot tables stay live for secondary cores, so BSS zeroing skips them. */
  .boot_tables (NOLOAD) : AT(ADDR(.boot_tables) - KERNEL_VMA_BASE) ALIGN(4096) {
    __boot_tables_start = .;
    *(.boot_tables)
    __boot_tables_end = .;
  } :data

  . = ALIGN(4096);
  /* One emergency stack per core for faults that find SP unusable, each above
   * an unmapped guard page. */
  __emergency_stride = 0x1000 + 0x4000;
  __emergency_start = .;
  . += 4 * __emergency_stride;
  __emergency_end = .;
  __kernel_end = .;

  /* One stack per core, each above an unmapped guard page. */
  __stack_guard_size = 0x1000;
  __stack_stride = __stack_guard_size + 0x400000;
  __stack_start = .;
  . += 4 * __stack_stride;
  __stack_end = .;

  /DISCARD/ : {
    *(.comment)
    *(.note.*)
    *(.eh_frame*)
  }
}
