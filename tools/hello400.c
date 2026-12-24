/* hello400.c - EL0 test program linked where stock static Linux programs are
 * (0x400000, the default of the GNU linker), an address the kernel used to
 * occupy. It prints where it runs and exits 0.
 *
 * Build: tools/build_test_programs.sh
 */

#define SYS_EXIT 0
#define SYS_WRITE 1
#define STDOUT_FD 1

static const char greeting[] = "hello400: running at 0x400000\n";
static const char misplaced[] = "hello400: FAIL, not linked at 0x400000\n";

static long lobster_syscall(long number, long a0, long a1, long a2) {
    register long x8 asm("x8") = number;
    register long x0 asm("x0") = a0;
    register long x1 asm("x1") = a1;
    register long x2 asm("x2") = a2;
    asm volatile("svc #0" : "+r"(x0) : "r"(x8), "r"(x1), "r"(x2) : "memory");
    return x0;
}

void _start(void) {
    unsigned long here = (unsigned long)&_start;
    int linked_low = here >= 0x400000UL && here < 0x500000UL;
    const char *text = linked_low ? greeting : misplaced;
    unsigned long length = linked_low ? sizeof(greeting) - 1 : sizeof(misplaced) - 1;
    lobster_syscall(SYS_WRITE, STDOUT_FD, (long)text, (long)length);
    lobster_syscall(SYS_EXIT, linked_low ? 0 : 1, 0, 0);
    for (;;) {
    }
}
