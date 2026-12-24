//! Timing of the desktop's frames: how far apart they start and how long each
//! one works. Read with the serial command `frametimes`.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::sync::Spinlock;

/// Frames kept: about half a minute at 30 frames a second.
const SAMPLES: usize = 1024;

/// Percentiles reported.
const MEDIAN: usize = 50;
const TAIL: usize = 95;

/// A ring of the last [`SAMPLES`] frames.
pub struct FrameProbe {
    /// `(interval since the previous start, time worked, pixels painted)`, the
    /// times in microseconds.
    samples: [(u32, u32, u32); SAMPLES],
    len: usize,
    next: usize,
    last_start_us: Option<u64>,
}

/// Median, 95th percentile and maximum of one measure, in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spread {
    /// 50th percentile.
    pub p50: u32,
    /// 95th percentile.
    pub p95: u32,
    /// Largest.
    pub max: u32,
}

/// What [`FrameProbe::report`] found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Frames measured.
    pub frames: usize,
    /// Time from one frame start to the next.
    pub interval: Spread,
    /// Time from a frame start to its end.
    pub work: Spread,
    /// Pixels repainted in the frame.
    pub painted: Spread,
}

impl FrameProbe {
    /// A probe that has seen nothing.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            samples: [(0, 0, 0); SAMPLES],
            len: 0,
            next: 0,
            last_start_us: None,
        }
    }

    /// Note a frame that ran from `start_us` to `end_us`. The first one after
    /// a reset has no interval and only sets the reference.
    pub fn record(&mut self, start_us: u64, end_us: u64, painted: u32) {
        let Some(previous) = self.last_start_us.replace(start_us) else {
            return;
        };
        self.samples[self.next] = (
            saturate(start_us.saturating_sub(previous)),
            saturate(end_us.saturating_sub(start_us)),
            painted,
        );
        self.next = (self.next + 1) % SAMPLES;
        self.len = (self.len + 1).min(SAMPLES);
    }

    /// Forget every frame.
    pub fn reset(&mut self) {
        self.len = 0;
        self.next = 0;
        self.last_start_us = None;
    }

    /// Percentiles of the frames kept.
    #[must_use]
    pub fn report(&self) -> Report {
        let kept = &self.samples[..self.len];
        Report {
            frames: self.len,
            interval: spread(kept.iter().map(|sample| sample.0).collect()),
            work: spread(kept.iter().map(|sample| sample.1).collect()),
            painted: spread(kept.iter().map(|sample| sample.2).collect()),
        }
    }
}

impl Default for FrameProbe {
    fn default() -> Self {
        Self::new()
    }
}

fn saturate(value: u64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// Nearest-rank percentiles.
fn spread(mut values: Vec<u32>) -> Spread {
    values.sort_unstable();
    let rank = |percent: usize| {
        let index = (values.len() * percent).div_ceil(100).saturating_sub(1);
        values.get(index).copied().unwrap_or(0)
    };
    Spread {
        p50: rank(MEDIAN),
        p95: rank(TAIL),
        max: values.last().copied().unwrap_or(0),
    }
}

/// The desktop's probe.
static DESKTOP: Spinlock<FrameProbe> = Spinlock::new(FrameProbe::new());

/// Pixels repainted since the last [`record`].
static PAINTED: AtomicU32 = AtomicU32::new(0);

/// Count repainted pixels towards the current frame.
pub fn painted(pixels: u64) {
    PAINTED.fetch_add(saturate(pixels), Ordering::Relaxed);
}

/// Note one desktop frame.
pub fn record(start_us: u64, end_us: u64) {
    let painted = PAINTED.swap(0, Ordering::Relaxed);
    DESKTOP.lock().record(start_us, end_us, painted);
}

/// Forget the desktop's frames.
pub fn reset() {
    DESKTOP.lock().reset();
}

/// Percentiles of the desktop's frames.
#[must_use]
pub fn report() -> Report {
    DESKTOP.lock().report()
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let mut probe = FrameProbe::new();
        let mut start = 0;
        probe.record(start, start, 0);
        for step in 1..=100_u64 {
            start += step;
            probe.record(start, start + 2 * step, 0);
        }
        let report = probe.report();
        assert_eq!(report.frames, 100);
        assert_eq!((report.interval.p50, report.interval.p95), (50, 95));
        assert_eq!((report.work.p95, report.work.max), (190, 200));
    }

    #[test]
    fn a_reset_forgets_the_frames_and_the_reference() {
        let mut probe = FrameProbe::new();
        probe.record(0, 1, 0);
        probe.record(10, 11, 0);
        probe.reset();
        probe.record(500, 501, 0);
        assert_eq!(probe.report(), Report::default());
    }

    #[test]
    fn the_ring_keeps_only_the_newest_frames() {
        let mut probe = FrameProbe::new();
        for frame in 0..(SAMPLES as u64 + 10) {
            probe.record(frame * 10, frame * 10 + 1, 0);
        }
        assert_eq!(probe.report().frames, SAMPLES);
    }
}
