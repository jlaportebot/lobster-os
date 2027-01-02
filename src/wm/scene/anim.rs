//! What a window looks like part-way through an animation: a destination
//! rectangle and an opacity, eased over time. Pure, so it is host tested.

use super::region::Rect;

const OPAQUE: u8 = 255;
/// Fixed-point one.
const ONE: u64 = 1024;
/// Size of a window at the far end of opening and closing, in percent.
const SHRUNK_PERCENT: u32 = 92;
/// How far a window slides when the workspace changes.
const SLIDE_PX: u32 = 80;

/// Where and how strongly a window is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pose {
    /// Screen rectangle the surface is scaled into.
    pub rect: Rect,
    /// Opacity of the whole window.
    pub alpha: u8,
}

impl Pose {
    /// The window as it rests.
    #[must_use]
    pub const fn solid(rect: Rect) -> Self {
        Self {
            rect,
            alpha: OPAQUE,
        }
    }

    const fn clear(rect: Rect) -> Self {
        Self { rect, alpha: 0 }
    }
}

/// Why a window is animating.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// It was created.
    Open,
    /// It was destroyed.
    Close,
    /// It goes to its taskbar button.
    Minimize,
    /// It comes back from its taskbar button.
    Restore,
    /// Maximise, restore or snap: from one rectangle to another.
    Morph,
    /// It arrives with a workspace change.
    SwitchIn,
    /// It leaves with a workspace change.
    SwitchOut,
}

impl Motion {
    /// How long the animation takes.
    #[must_use]
    pub const fn duration_ms(self) -> u64 {
        match self {
            Motion::Close => 130,
            Motion::Open | Motion::Morph => 160,
            Motion::Minimize | Motion::Restore | Motion::SwitchIn | Motion::SwitchOut => 180,
        }
    }

    /// True if the window is gone from the screen afterwards.
    #[must_use]
    pub const fn is_leaving(self) -> bool {
        matches!(self, Motion::Close | Motion::Minimize | Motion::SwitchOut)
    }

    /// First and last pose. `window` is where the window rests (for
    /// [`Motion::Morph`] its new place), `other` the rectangle at the far end:
    /// the taskbar button, or the old place of a morph.
    #[must_use]
    pub fn ends(self, window: Rect, other: Rect) -> (Pose, Pose) {
        let rest = Pose::solid(window);
        match self {
            Motion::Open => (Pose::clear(shrunk(window)), rest),
            Motion::Close => (rest, Pose::clear(shrunk(window))),
            Motion::Minimize => (rest, Pose::clear(other)),
            Motion::Restore => (Pose::clear(other), rest),
            Motion::Morph => (Pose::solid(other), rest),
            Motion::SwitchIn => (Pose::clear(slid(window)), rest),
            Motion::SwitchOut => (rest, Pose::clear(slid(window))),
        }
    }
}

fn shrunk(rect: Rect) -> Rect {
    let (w, h) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
    let (sw, sh) = (w * SHRUNK_PERCENT / 100, h * SHRUNK_PERCENT / 100);
    Rect::from_xywh(rect.x0 + (w - sw) / 2, rect.y0 + (h - sh) / 2, sw, sh)
}

fn slid(rect: Rect) -> Rect {
    Rect {
        x0: rect.x0 + SLIDE_PX,
        x1: rect.x1 + SLIDE_PX,
        ..rect
    }
}

/// Cubic ease-out of `t` in `0..=ONE`.
fn ease_out(t: u64) -> u64 {
    let left = ONE - t.min(ONE);
    ONE - left * left * left / (ONE * ONE)
}

fn mix(from: u32, to: u32, t: u64) -> u32 {
    let (from, to, t) = (i64::from(from), i64::from(to), t as i64);
    (from + (to - from) * t / ONE as i64) as u32
}

/// One running animation.
#[derive(Clone, Copy, Debug)]
pub struct Anim {
    /// Pose at the start.
    pub from: Pose,
    /// Pose at the end.
    pub to: Pose,
    /// Clock time it began.
    pub start_ms: u64,
    /// How long it runs.
    pub duration_ms: u64,
}

impl Anim {
    /// The pose at clock time `now_ms`.
    #[must_use]
    pub fn pose_at(&self, now_ms: u64) -> Pose {
        let elapsed = now_ms.saturating_sub(self.start_ms);
        if elapsed >= self.duration_ms {
            return self.to;
        }
        let t = ease_out(elapsed * ONE / self.duration_ms);
        let (a, b) = (self.from.rect, self.to.rect);
        Pose {
            rect: Rect {
                x0: mix(a.x0, b.x0, t),
                y0: mix(a.y0, b.y0, t),
                x1: mix(a.x1, b.x1, t),
                y1: mix(a.y1, b.y1, t),
            },
            alpha: mix(u32::from(self.from.alpha), u32::from(self.to.alpha), t) as u8,
        }
    }

    /// True once the end is reached.
    #[must_use]
    pub fn is_done(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.start_ms) >= self.duration_ms
    }
}
