//! The EL1 physical timer in one-shot mode (ADR 0003 step K2). It is set to an
//! absolute counter value, so a deadline already past interrupts at once.

/// Nanoseconds in a second.
const NANOS: u128 = 1_000_000_000;

/// Counter ticks per second.
#[must_use]
pub fn frequency() -> u64 {
    let hz: u64;
    // SAFETY: reading the counter frequency has no side effect.
    unsafe { core::arch::asm!("mrs {}, cntfrq_el0", out(reg) hz) };
    hz.max(1)
}

/// The counter now.
#[must_use]
pub fn ticks() -> u64 {
    let count: u64;
    // SAFETY: reading the counter has no side effect; `isb` keeps the read
    // from being taken early.
    unsafe { core::arch::asm!("isb", "mrs {}, cntpct_el0", out(reg) count) };
    count
}

/// The counter now, in nanoseconds.
#[must_use]
pub fn nanos() -> u64 {
    (u128::from(ticks()) * NANOS / u128::from(frequency())) as u64
}

/// Counter ticks in `microseconds`, rounded up.
#[must_use]
pub fn ticks_in_us(microseconds: u64) -> u64 {
    let ticks = (u128::from(microseconds) * u128::from(frequency())).div_ceil(1_000_000);
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

/// True when the timer's condition is met: its interrupt is pending.
#[must_use]
pub fn fired() -> bool {
    /// CNTP_CTL.ISTATUS.
    const ISTATUS: u64 = 1 << 2;
    let control: u64;
    // SAFETY: reading the control register has no side effect.
    unsafe { core::arch::asm!("isb", "mrs {}, cntp_ctl_el0", out(reg) control) };
    control & ISTATUS != 0
}

/// The compare value the timer is armed with, if it is.
#[must_use]
pub fn armed() -> Option<u64> {
    let (compare, control): (u64, u64);
    // SAFETY: reading the two registers has no side effect.
    unsafe {
        core::arch::asm!("isb", "mrs {}, cntp_cval_el0", "mrs {}, cntp_ctl_el0",
            out(reg) compare, out(reg) control);
    }
    (control & 1 != 0).then_some(compare)
}

/// Interrupt when the counter reaches `deadline`; never, when None.
pub fn set(deadline: Option<u64>) {
    let (compare, control) = deadline.map_or((u64::MAX, 0_u64), |at| (at, 1));
    // SAFETY: only programs this core's timer; CTL 1 is enabled and unmasked.
    unsafe {
        core::arch::asm!(
            "msr cntp_cval_el0, {compare}",
            "msr cntp_ctl_el0, {control}",
            "isb",
            compare = in(reg) compare,
            control = in(reg) control,
        );
    }
}
