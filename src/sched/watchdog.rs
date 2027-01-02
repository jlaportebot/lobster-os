//! 5-second per-core lockup detector (ADR 0003 step K2b).
//!
//! Every online core writes a monotonic nanosecond heartbeat into its atomic
//! slot on each timer IRQ / scheduler tick. Another core calls
//! [`Watchdog::check_all`] and emits a diagnostic [`LockupReport`] if any
//! online core has been silent for at least [`LOCKUP_TIMEOUT_NS`] without
//! panicking normal boots.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Maximum number of logical CPU cores monitored.
pub const MAX_CORES: usize = 4;

/// Silence threshold before a core is reported as locked up (5 seconds).
pub const LOCKUP_TIMEOUT_NS: u64 = 5_000_000_000;

/// Diagnostic snapshot emitted when an online core misses heartbeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockupReport {
    /// Core ID suspected of being locked up.
    pub core_id: usize,
    /// Nanoseconds elapsed since the last recorded heartbeat.
    pub silent_ns: u64,
    /// Last recorded program counter on that core.
    pub last_pc: u64,
    /// Last recorded link register on that core.
    pub last_lr: u64,
    /// Last recorded thread ID / slot on that core.
    pub last_tid: u64,
}

/// Lock-free per-core heartbeat state.
pub struct CoreHeartbeat {
    online: AtomicBool,
    idle: AtomicBool,
    last_heartbeat_ns: AtomicU64,
    reported: AtomicBool,
    last_pc: AtomicU64,
    last_lr: AtomicU64,
    last_tid: AtomicU64,
}

impl CoreHeartbeat {
    /// Creates an offline heartbeat slot.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            online: AtomicBool::new(false),
            idle: AtomicBool::new(false),
            last_heartbeat_ns: AtomicU64::new(0),
            reported: AtomicBool::new(false),
            last_pc: AtomicU64::new(0),
            last_lr: AtomicU64::new(0),
            last_tid: AtomicU64::new(0),
        }
    }

    /// Marks the core online with an initial heartbeat at `now_ns`.
    pub fn set_online(&self, now_ns: u64) {
        self.last_heartbeat_ns.store(now_ns, Ordering::Release);
        self.reported.store(false, Ordering::Release);
        self.online.store(true, Ordering::Release);
    }

    /// Marks the core offline and clears any lockup state.
    pub fn set_offline(&self) {
        self.online.store(false, Ordering::Release);
        self.reported.store(false, Ordering::Release);
    }

    /// Updates the heartbeat timestamp and clears the reported latch.
    pub fn record(&self, now_ns: u64, tid: u64, pc: u64, lr: u64) {
        self.last_tid.store(tid, Ordering::Relaxed);
        self.last_pc.store(pc, Ordering::Relaxed);
        self.last_lr.store(lr, Ordering::Relaxed);
        self.last_heartbeat_ns.store(now_ns, Ordering::Release);
        self.reported.store(false, Ordering::Release);
    }

    /// Marks whether the core is intentionally idle in `wfi`.
    pub fn set_idle(&self, idle: bool) {
        self.idle.store(idle, Ordering::Release);
    }

    /// Checks whether this core has exceeded `timeout_ns` of silence.
    pub fn check(&self, core_id: usize, now_ns: u64, timeout_ns: u64) -> Option<LockupReport> {
        if !self.online.load(Ordering::Acquire) || self.idle.load(Ordering::Acquire) {
            return None;
        }
        let last = self.last_heartbeat_ns.load(Ordering::Acquire);
        let silent_ns = now_ns.saturating_sub(last);
        if silent_ns < timeout_ns {
            return None;
        }
        if self.reported.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(LockupReport {
            core_id,
            silent_ns,
            last_pc: self.last_pc.load(Ordering::Relaxed),
            last_lr: self.last_lr.load(Ordering::Relaxed),
            last_tid: self.last_tid.load(Ordering::Relaxed),
        })
    }
}

impl Default for CoreHeartbeat {
    fn default() -> Self {
        Self::new()
    }
}

/// Multi-core lockup watchdog table.
pub struct Watchdog {
    cores: [CoreHeartbeat; MAX_CORES],
}

impl Watchdog {
    /// Creates a watchdog with all cores initially offline.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            cores: [
                CoreHeartbeat::new(),
                CoreHeartbeat::new(),
                CoreHeartbeat::new(),
                CoreHeartbeat::new(),
            ],
        }
    }

    /// Marks `core_id` online at `now_ns`.
    pub fn set_online(&self, core_id: usize, now_ns: u64) {
        if let Some(slot) = self.cores.get(core_id) {
            slot.set_online(now_ns);
        }
    }

    /// Marks whether `core_id` is intentionally idle in `wfi`.
    pub fn set_idle(&self, core_id: usize, idle: bool) {
        if let Some(slot) = self.cores.get(core_id) {
            slot.set_idle(idle);
        }
    }

    /// Records a heartbeat for `core_id`.
    pub fn record(&self, core_id: usize, now_ns: u64, tid: u64, pc: u64, lr: u64) {
        if let Some(slot) = self.cores.get(core_id) {
            slot.record(now_ns, tid, pc, lr);
        }
    }

    /// Checks all cores other than `checker_core` and returns the first new
    /// lockup report, if any.
    pub fn check_other_cores(
        &self,
        checker_core: usize,
        now_ns: u64,
        timeout_ns: u64,
    ) -> Option<LockupReport> {
        for (core_id, slot) in self.cores.iter().enumerate() {
            if core_id == checker_core {
                continue;
            }
            if let Some(report) = slot.check(core_id, now_ns, timeout_ns) {
                return Some(report);
            }
        }
        None
    }
}

impl Default for Watchdog {
    fn default() -> Self {
        Self::new()
    }
}

/// Global lock-free watchdog instance shared across all cores.
static GLOBAL_WATCHDOG: Watchdog = Watchdog::new();

/// Returns a reference to the global watchdog table.
#[must_use]
pub fn global() -> &'static Watchdog {
    &GLOBAL_WATCHDOG
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_cores_never_report_lockup() {
        let wd = Watchdog::new();
        assert_eq!(
            wd.check_other_cores(0, 100 * LOCKUP_TIMEOUT_NS, LOCKUP_TIMEOUT_NS),
            None
        );
    }

    #[test]
    fn reports_lockup_after_five_seconds_once_until_heartbeat_resumes() {
        let wd = Watchdog::new();
        wd.set_online(1, 1_000_000_000);
        wd.record(1, 1_000_000_000, 7, 0x1000, 0x2000);
        // Before timeout: no report.
        assert_eq!(
            wd.check_other_cores(0, 5_999_999_999, LOCKUP_TIMEOUT_NS),
            None
        );
        // At timeout: one report with saved PC/LR/TID.
        let report = wd.check_other_cores(0, 6_000_000_000, LOCKUP_TIMEOUT_NS);
        assert_eq!(
            report,
            Some(LockupReport {
                core_id: 1,
                silent_ns: 5_000_000_000,
                last_pc: 0x1000,
                last_lr: 0x2000,
                last_tid: 7,
            })
        );
        // Suppressed while still silent.
        assert_eq!(
            wd.check_other_cores(0, 7_000_000_000, LOCKUP_TIMEOUT_NS),
            None
        );
        // Heartbeat clears latch; another 5s stall reports again.
        wd.record(1, 7_000_000_000, 7, 0x3000, 0x4000);
        assert_eq!(
            wd.check_other_cores(0, 11_000_000_000, LOCKUP_TIMEOUT_NS),
            None
        );
        let second = wd.check_other_cores(0, 12_000_000_000, LOCKUP_TIMEOUT_NS);
        assert_eq!(second.map(|r| r.last_pc), Some(0x3000));
    }

    #[test]
    fn checker_does_not_report_itself() {
        let wd = Watchdog::new();
        wd.set_online(0, 0);
        assert_eq!(
            wd.check_other_cores(0, LOCKUP_TIMEOUT_NS * 2, LOCKUP_TIMEOUT_NS),
            None
        );
    }

    #[test]
    fn idle_cores_never_report_lockup() {
        let wd = Watchdog::new();
        wd.set_online(1, 0);
        wd.set_idle(1, true);
        assert_eq!(
            wd.check_other_cores(0, LOCKUP_TIMEOUT_NS * 2, LOCKUP_TIMEOUT_NS),
            None
        );
        wd.set_idle(1, false);
        assert!(wd
            .check_other_cores(0, LOCKUP_TIMEOUT_NS * 2, LOCKUP_TIMEOUT_NS)
            .is_some());
    }
}
