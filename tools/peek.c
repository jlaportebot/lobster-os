/* peek.c - EL0 test program: reads an address that only the kernel may use.
 * The kernel must kill the process; printing the FAIL line means it did not.
 *
 * Built twice: -DPEEK_ADDRESS=0x80000 (where the kernel image used to be
 * mapped) and -DPEEK_ADDRESS=0xFFFF800000080000 (where it is linked now).
 *
 * Build: tools/build_test_programs.sh
 */

#define SYS_EXIT 0
#define SYS_WRITE 1
#define STDOUT_FD 1

static const char before[] = "peek: reading a kernel address\n";
static const char after[] = "peek: FAIL, the read was not blocked\n";

static long lobster_syscall(long number, long a0, long a1, long a2) {
    register long x8 asm("x8") = number;
    register long x0 asm("x0") = a0;
    register long x1 asm("x1") = a1;
    register long x2 asm("x2") = a2;
    asm volatile("svc #0" : "+r"(x0) : "r"(x8), "r"(x1), "r"(x2) : "memory");
    return x0;
}

void _start(void) {
    lobster_syscall(SYS_WRITE, STDOUT_FD, (long)before, (long)(sizeof(before) - 1));
    (void)*(volatile unsigned long *)PEEK_ADDRESS;
    lobster_syscall(SYS_WRITE, STDOUT_FD, (long)after, (long)(sizeof(after) - 1));
    lobster_syscall(SYS_EXIT, 1, 0, 0);
    for (;;) {
    }
}
