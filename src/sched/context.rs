//! The registers a thread keeps while it is off the CPU (ADR 0003 step K2):
//! exactly the callee-saved ones, because every switch is a function call.
//! DAIF stays in a local of the switching function, on the thread's own stack.

/// Callee-saved state: x19-x30, SP and d8-d15.
#[repr(C)]
#[derive(Default)]
pub struct Context {
    /// x19 to x30.
    x19_to_x30: [u64; 12],
    sp: u64,
    d8_to_d15: [u64; 8],
}

/// Index of x19, which carries the argument of a new thread.
const X19: usize = 0;
/// Index of x30, where a switch returns to.
const X30: usize = 11;

impl Context {
    /// A context that enters `thread_start(argument)` on the stack ending at
    /// `stack_top`.
    #[must_use]
    pub fn entering(argument: u64, stack_top: u64) -> Self {
        let mut context = Self {
            sp: stack_top,
            ..Self::default()
        };
        context.x19_to_x30[X19] = argument;
        context.x19_to_x30[X30] = thread_trampoline as *const () as u64;
        context
    }
}

/// Where a new thread's first switch "returns" to.
#[unsafe(naked)]
unsafe extern "C" fn thread_trampoline() {
    core::arch::naked_asm!(
        "mov x29, xzr",
        "mov x0, x19",
        "bl {start}",
        "brk #0",
        start = sym super::thread::thread_start,
    )
}

/// Save the callee-saved registers into `prev`, load those of `next` and
/// return on `next`'s stack.
///
/// # Safety
/// IRQs are masked, `prev` is the running thread's context, and `next` was
/// saved by this function or made by [`Context::entering`] on a live stack.
#[unsafe(naked)]
pub unsafe extern "C" fn switch_to(prev: *mut Context, next: *const Context) {
    core::arch::naked_asm!(
        "stp x19, x20, [x0, #0]",
        "stp x21, x22, [x0, #16]",
        "stp x23, x24, [x0, #32]",
        "stp x25, x26, [x0, #48]",
        "stp x27, x28, [x0, #64]",
        "stp x29, x30, [x0, #80]",
        "mov x9, sp",
        "str x9, [x0, #96]",
        "stp d8, d9, [x0, #104]",
        "stp d10, d11, [x0, #120]",
        "stp d12, d13, [x0, #136]",
        "stp d14, d15, [x0, #152]",
        "ldp d8, d9, [x1, #104]",
        "ldp d10, d11, [x1, #120]",
        "ldp d12, d13, [x1, #136]",
        "ldp d14, d15, [x1, #152]",
        "ldr x9, [x1, #96]",
        "mov sp, x9",
        "ldp x19, x20, [x1, #0]",
        "ldp x21, x22, [x1, #16]",
        "ldp x23, x24, [x1, #32]",
        "ldp x25, x26, [x1, #48]",
        "ldp x27, x28, [x1, #64]",
        "ldp x29, x30, [x1, #80]",
        "ret",
    )
}
