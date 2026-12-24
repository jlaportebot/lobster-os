//! The windows that are animating, at most one animation per window.

use alloc::vec::Vec;

use super::anim::{Anim, Motion, Pose};
use super::region::Rect;

/// One animating window.
#[derive(Clone, Copy, Debug)]
pub struct Track {
    /// Window id.
    pub id: u32,
    /// Why it moves.
    pub motion: Motion,
    /// Its path.
    pub anim: Anim,
    /// Stacking order, for a window that has already left the stack.
    pub z_order: u32,
    /// The pose this frame.
    pub pose: Pose,
}

/// What [`Motions::start`] needs to know about the window.
#[derive(Clone, Copy, Debug)]
pub struct Subject {
    /// Window id.
    pub id: u32,
    /// Where it rests.
    pub window: Rect,
    /// Its taskbar button, or its old place for a morph.
    pub other: Rect,
    /// Stacking order.
    pub z_order: u32,
}

/// The running animations.
#[derive(Default)]
pub struct Motions {
    tracks: Vec<Track>,
}

impl Motions {
    /// Start `motion`. A window that is already animating carries on from the
    /// pose it has now.
    pub fn start(&mut self, subject: Subject, motion: Motion, now_ms: u64) {
        let (mut from, to) = motion.ends(subject.window, subject.other);
        if let Some(running) = self.get(subject.id) {
            from = running.anim.pose_at(now_ms);
        }
        self.cancel(subject.id);
        self.tracks.push(Track {
            id: subject.id,
            motion,
            anim: Anim {
                from,
                to,
                start_ms: now_ms,
                duration_ms: motion.duration_ms(),
            },
            z_order: subject.z_order,
            pose: from,
        });
    }

    /// The animation of window `id`.
    #[must_use]
    pub fn get(&self, id: u32) -> Option<&Track> {
        self.tracks.iter().find(|track| track.id == id)
    }

    /// Every running animation.
    #[must_use]
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// Stop animating `id`; returns the pose it was last drawn in.
    pub fn cancel(&mut self, id: u32) -> Option<Pose> {
        let index = self.tracks.iter().position(|track| track.id == id)?;
        Some(self.tracks.swap_remove(index).pose)
    }

    /// Move every animation to `now_ms`. `damage` receives the pose each
    /// window had and the one it has now; `finished` each animation that
    /// ended, which is then forgotten.
    pub fn advance(
        &mut self,
        now_ms: u64,
        mut damage: impl FnMut(Rect),
        mut finished: impl FnMut(&Track),
    ) {
        self.tracks.retain_mut(|track| {
            damage(track.pose.rect);
            track.pose = track.anim.pose_at(now_ms);
            damage(track.pose.rect);
            let is_running = !track.anim.is_done(now_ms);
            if !is_running {
                finished(track);
            }
            is_running
        });
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    const WINDOW: Rect = Rect {
        x0: 100,
        y0: 100,
        x1: 500,
        y1: 400,
    };
    const BUTTON: Rect = Rect {
        x0: 200,
        y0: 1040,
        x1: 240,
        y1: 1080,
    };

    fn subject() -> Subject {
        Subject {
            id: 7,
            window: WINDOW,
            other: BUTTON,
            z_order: 3,
        }
    }

    fn started(motion: Motion) -> Motions {
        let mut motions = Motions::default();
        motions.start(subject(), motion, 1000);
        motions
    }

    fn run(motions: &mut Motions, now_ms: u64) -> usize {
        let mut finished = 0;
        motions.advance(now_ms, |_| {}, |_| finished += 1);
        finished
    }

    #[test]
    fn every_motion_starts_and_ends_where_it_should() {
        use Motion::*;
        for motion in [Open, Close, Minimize, Restore, Morph, SwitchIn, SwitchOut] {
            let mut motions = started(motion);
            let (from, to) = motion.ends(WINDOW, BUTTON);
            let track = *motions.get(7).expect("running");
            assert_eq!(track.pose, from, "{motion:?}");
            assert_eq!(track.anim.pose_at(1000 + motion.duration_ms()), to);
            assert_eq!(run(&mut motions, 1000 + motion.duration_ms()), 1);
            assert!(motions.tracks().is_empty());
            assert!((120..=200).contains(&motion.duration_ms()));
        }
    }

    #[test]
    fn opening_grows_and_fades_in_fast_first() {
        let mut motions = started(Motion::Open);
        assert_eq!(motions.get(7).unwrap().pose.alpha, 0);
        run(&mut motions, 1040);
        let quarter = motions.get(7).unwrap().pose;
        run(&mut motions, 1120);
        let late = motions.get(7).unwrap().pose;
        // Ease-out: more than half of the way after a quarter of the time.
        assert!(quarter.alpha > 128, "{quarter:?}");
        assert!(late.alpha > quarter.alpha);
        assert!(late.rect.x0 < quarter.rect.x0 && late.rect.x1 > quarter.rect.x1);
    }

    #[test]
    fn an_interrupted_animation_carries_on_from_where_it_was() {
        let mut motions = started(Motion::Minimize);
        run(&mut motions, 1060);
        let now = motions.get(7).unwrap().pose;
        motions.start(subject(), Motion::Restore, 1060);
        let track = *motions.get(7).unwrap();
        assert_eq!((track.pose, track.anim.to), (now, Pose::solid(WINDOW)));
        assert_eq!(motions.tracks().len(), 1);
    }

    #[test]
    fn a_window_closed_while_opening_fades_from_its_pose() {
        let mut motions = started(Motion::Open);
        run(&mut motions, 1030);
        let now = motions.get(7).unwrap().pose;
        motions.start(subject(), Motion::Close, 1030);
        assert_eq!(motions.get(7).unwrap().pose, now);
        assert_eq!(run(&mut motions, 1030 + 130), 1);
        assert!(motions.get(7).is_none());
    }

    #[test]
    fn advancing_damages_the_old_and_the_new_place() {
        let mut motions = started(Motion::Restore);
        let mut damaged = Vec::new();
        motions.advance(1090, |rect| damaged.push(rect), |_| {});
        assert_eq!(damaged[0], BUTTON);
        assert_eq!(damaged[1], motions.get(7).unwrap().pose.rect);
    }
}
