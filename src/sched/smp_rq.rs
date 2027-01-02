//! Pure SMP runqueue placement, work stealing, and lock-order helpers
//! (ADR 0003 step K2b).
//!
//! Strict lock order (see [`crate::sched`]):
//! `kernel lock -> run queues (ascending core id 0 < 1 < 2 < 3) -> wait queue -> timer queue`.

/// Maximum number of logical CPU cores.
pub const MAX_CORES: usize = 4;

/// Bitmask of CPU cores a thread is allowed to run on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AffinityMask(u8);

impl AffinityMask {
    /// Allows running on any of the [`MAX_CORES`] cores.
    pub const ALL: Self = Self((1 << MAX_CORES) - 1);

    /// Creates a mask allowing only the specified core.
    #[must_use]
    pub const fn single(core: usize) -> Self {
        if core >= MAX_CORES {
            return Self(0);
        }
        Self(1 << core)
    }

    /// Creates a mask from raw bits, clamped to [`MAX_CORES`].
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & ((1 << MAX_CORES) - 1))
    }

    /// Returns true if `core` is allowed by this mask.
    #[must_use]
    pub const fn allows(self, core: usize) -> bool {
        if core >= MAX_CORES {
            return false;
        }
        (self.0 & (1 << core)) != 0
    }

    /// Returns the raw bitmask.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }
}

/// Read-only load snapshot for one CPU core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreLoad {
    /// Whether the core is online and accepting work.
    pub online: bool,
    /// Whether the core is currently executing its idle thread.
    pub is_idle: bool,
    /// Number of runnable threads queued on this core.
    pub runnable: usize,
}

impl CoreLoad {
    /// Creates an offline core snapshot.
    #[must_use]
    pub const fn offline() -> Self {
        Self {
            online: false,
            is_idle: false,
            runnable: 0,
        }
    }
}

/// Selects the target core for a waking thread:
/// 1. `last_cpu` if online, allowed by `affinity`, and idle.
/// 2. Any other online, allowed, idle core (lowest id first).
/// 3. The least-loaded online, allowed core (lowest id on ties).
#[must_use]
pub fn select_wake_cpu(
    loads: &[CoreLoad; MAX_CORES],
    last_cpu: usize,
    affinity: AffinityMask,
) -> Option<usize> {
    if is_usable_idle(loads, last_cpu, affinity) {
        return Some(last_cpu);
    }
    if let Some(idle_cpu) = find_first_idle(loads, affinity) {
        return Some(idle_cpu);
    }
    find_least_loaded(loads, affinity)
}

fn is_usable_idle(loads: &[CoreLoad; MAX_CORES], core: usize, affinity: AffinityMask) -> bool {
    let Some(load) = loads.get(core) else {
        return false;
    };
    load.online && load.is_idle && affinity.allows(core)
}

fn find_first_idle(loads: &[CoreLoad; MAX_CORES], affinity: AffinityMask) -> Option<usize> {
    loads.iter().enumerate().find_map(|(core, load)| {
        (load.online && load.is_idle && affinity.allows(core)).then_some(core)
    })
}

fn find_least_loaded(loads: &[CoreLoad; MAX_CORES], affinity: AffinityMask) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for (core, load) in loads.iter().enumerate() {
        if !load.online || !affinity.allows(core) {
            continue;
        }
        let is_better = best.is_none_or(|(_, best_load)| load.runnable < best_load);
        if is_better {
            best = Some((core, load.runnable));
        }
    }
    best.map(|(core, _)| core)
}

/// Finds the busiest other online core with at least 2 runnable threads so an
/// idle core (`thief_core`) can steal one thread without ping-ponging.
#[must_use]
pub fn find_steal_victim(loads: &[CoreLoad; MAX_CORES], thief_core: usize) -> Option<usize> {
    let mut victim: Option<(usize, usize)> = None;
    for (core, load) in loads.iter().enumerate() {
        if core == thief_core || !load.online || load.runnable < 2 {
            continue;
        }
        let is_busier = victim.is_none_or(|(_, best_load)| load.runnable > best_load);
        if is_busier {
            victim = Some((core, load.runnable));
        }
    }
    victim.map(|(core, _)| core)
}

/// Returns two core IDs ordered strictly ascending (`first < second`) so
/// cross-core runqueue locking can never deadlock.
#[must_use]
pub const fn ordered_core_pair(a: usize, b: usize) -> (usize, usize) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle_load() -> CoreLoad {
        CoreLoad {
            online: true,
            is_idle: true,
            runnable: 0,
        }
    }

    fn busy_load(runnable: usize) -> CoreLoad {
        CoreLoad {
            online: true,
            is_idle: false,
            runnable,
        }
    }

    #[test]
    fn prefers_last_cpu_when_idle_and_allowed() {
        let loads = [idle_load(), idle_load(), idle_load(), idle_load()];
        assert_eq!(select_wake_cpu(&loads, 2, AffinityMask::ALL), Some(2));
    }

    #[test]
    fn picks_another_idle_core_when_last_cpu_is_busy() {
        let loads = [busy_load(3), idle_load(), busy_load(1), idle_load()];
        assert_eq!(select_wake_cpu(&loads, 0, AffinityMask::ALL), Some(1));
    }

    #[test]
    fn picks_least_loaded_when_all_allowed_cores_are_busy() {
        let loads = [busy_load(5), busy_load(2), busy_load(1), busy_load(4)];
        assert_eq!(select_wake_cpu(&loads, 0, AffinityMask::ALL), Some(2));
    }

    #[test]
    fn respects_affinity_mask() {
        let loads = [idle_load(), idle_load(), busy_load(4), busy_load(2)];
        let mask = AffinityMask::from_bits(0b1100);
        assert_eq!(select_wake_cpu(&loads, 0, mask), Some(3));
        assert_eq!(select_wake_cpu(&loads, 0, AffinityMask::from_bits(0)), None);
    }

    #[test]
    fn steal_victim_requires_at_least_two_runnable_threads() {
        let loads = [busy_load(1), idle_load(), busy_load(3), busy_load(2)];
        assert_eq!(find_steal_victim(&loads, 1), Some(2));
        let light = [busy_load(1), idle_load(), busy_load(1), CoreLoad::offline()];
        assert_eq!(find_steal_victim(&light, 1), None);
    }

    #[test]
    fn ordered_core_pair_prevents_lock_inversion() {
        assert_eq!(ordered_core_pair(3, 1), (1, 3));
        assert_eq!(ordered_core_pair(0, 2), (0, 2));
        assert_eq!(ordered_core_pair(2, 2), (2, 2));
    }
}
