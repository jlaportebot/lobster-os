//! Screen rectangles, the pending damage list and the small rectangle sets
//! used to skip pixels that an opaque window hides.

/// Damage rectangles kept before they collapse into one bounding box.
const MAX_DAMAGE_RECTS: usize = 16;
/// Pieces a [`Region`] may be cut into before it stops being refined.
const MAX_PIECES: usize = 16;

/// A screen rectangle: `x0,y0` inclusive, `x1,y1` exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    /// Left edge.
    pub x0: u32,
    /// Top edge.
    pub y0: u32,
    /// One past the right edge.
    pub x1: u32,
    /// One past the bottom edge.
    pub y1: u32,
}

impl Rect {
    /// A rectangle holding no pixel.
    pub const EMPTY: Rect = Rect {
        x0: 0,
        y0: 0,
        x1: 0,
        y1: 0,
    };

    /// The rectangle with top-left `x,y` and size `w` by `h`.
    #[must_use]
    pub fn from_xywh(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self {
            x0: x,
            y0: y,
            x1: x.saturating_add(w),
            y1: y.saturating_add(h),
        }
    }

    /// True if it holds no pixel.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    /// True if the two share a pixel.
    #[must_use]
    pub fn intersects(&self, other: &Rect) -> bool {
        self.x0 < other.x1 && other.x0 < self.x1 && self.y0 < other.y1 && other.y0 < self.y1
    }

    /// The bounding box of both.
    #[must_use]
    pub fn union(&self, other: &Rect) -> Rect {
        Rect {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    /// Number of pixels.
    #[must_use]
    pub fn area(&self) -> u64 {
        u64::from(self.x1.saturating_sub(self.x0)) * u64::from(self.y1.saturating_sub(self.y0))
    }

    /// The part inside a `w` by `h` screen.
    #[must_use]
    pub fn clamp_to(&self, w: u32, h: u32) -> Rect {
        Rect {
            x0: self.x0.min(w),
            y0: self.y0.min(h),
            x1: self.x1.min(w),
            y1: self.y1.min(h),
        }
    }

    /// The up to four rectangles of `self` that an intersecting `hole` does
    /// not cover: above, below, left and right of it.
    fn minus(&self, hole: &Rect) -> [Rect; 4] {
        let top = hole.y0.max(self.y0);
        let bottom = hole.y1.min(self.y1);
        let beside = Rect {
            y0: top,
            y1: bottom,
            ..*self
        };
        [
            Rect { y1: top, ..*self },
            Rect {
                y0: bottom,
                ..*self
            },
            Rect {
                x1: hole.x0.max(self.x0),
                ..beside
            },
            Rect {
                x0: hole.x1.min(self.x1),
                ..beside
            },
        ]
    }
}

/// Pending screen damage: a short list of disjoint rectangles.
pub struct DamageList {
    rects: [Rect; MAX_DAMAGE_RECTS],
    len: usize,
}

impl DamageList {
    /// No damage.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            rects: [Rect::EMPTY; MAX_DAMAGE_RECTS],
            len: 0,
        }
    }

    /// Add a rectangle. One that overlaps another is merged with it if the
    /// bounding box is no larger than the two together; otherwise only the
    /// part not covered yet is added, so that a move never repaints more than
    /// the old and the new place. A full list collapses into one box.
    pub fn add(&mut self, rect: Rect) {
        if rect.is_empty() {
            return;
        }
        if let Some(index) = (0..self.len).find(|&i| self.rects[i].intersects(&rect)) {
            let other = self.rects[index];
            let both = other.union(&rect);
            if both.area() <= other.area() + rect.area() {
                self.len -= 1;
                self.rects[index] = self.rects[self.len];
                self.add(both);
            } else {
                for part in rect.minus(&other) {
                    self.add(part);
                }
            }
            return;
        }
        if self.len == MAX_DAMAGE_RECTS {
            let all = self.rects.iter().fold(rect, |all, other| all.union(other));
            self.len = 0;
            self.add(all);
            return;
        }
        self.rects[self.len] = rect;
        self.len += 1;
    }

    /// Remove and return all pending rectangles.
    pub fn take(&mut self) -> ([Rect; MAX_DAMAGE_RECTS], usize) {
        let taken = (self.rects, self.len);
        self.len = 0;
        taken
    }

    /// True if nothing is pending.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Default for DamageList {
    fn default() -> Self {
        Self::new()
    }
}

/// A set of disjoint rectangles: what of a damaged area is still to paint.
#[derive(Clone, Copy)]
pub struct Region {
    pieces: [Rect; MAX_PIECES],
    len: usize,
}

impl Region {
    /// The region covering `rect`.
    #[must_use]
    pub fn new(rect: Rect) -> Self {
        let mut pieces = [Rect::EMPTY; MAX_PIECES];
        pieces[0] = rect;
        Self {
            pieces,
            len: usize::from(!rect.is_empty()),
        }
    }

    /// The rectangles.
    #[must_use]
    pub fn pieces(&self) -> &[Rect] {
        &self.pieces[..self.len]
    }

    /// Remove `hole`. If the result would need too many pieces the region is
    /// left as it was: painting more than needed is always correct.
    pub fn subtract(&mut self, hole: Rect) {
        if hole.is_empty() {
            return;
        }
        let mut next = Self::new(Rect::EMPTY);
        for piece in self.pieces() {
            let parts = if piece.intersects(&hole) {
                piece.minus(&hole)
            } else {
                [*piece, Rect::EMPTY, Rect::EMPTY, Rect::EMPTY]
            };
            for part in parts.iter().filter(|part| !part.is_empty()) {
                if next.len == MAX_PIECES {
                    return;
                }
                next.pieces[next.len] = *part;
                next.len += 1;
            }
        }
        *self = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x0: u32, y0: u32, x1: u32, y1: u32) -> Rect {
        Rect { x0, y0, x1, y1 }
    }

    #[test]
    fn empty_rects_are_ignored() {
        let mut list = DamageList::new();
        list.add(rect(5, 5, 5, 9));
        assert!(list.is_empty());
    }

    #[test]
    fn disjoint_rects_stay_separate() {
        let mut list = DamageList::new();
        list.add(rect(0, 0, 10, 10));
        list.add(rect(100, 100, 110, 110));
        let (rects, count) = list.take();
        assert_eq!(count, 2);
        assert_eq!(rects[0], rect(0, 0, 10, 10));
        assert_eq!(rects[1], rect(100, 100, 110, 110));
        assert!(list.is_empty());
    }

    #[test]
    fn overlapping_rects_merge_into_their_bounding_box() {
        let mut list = DamageList::new();
        list.add(rect(0, 0, 10, 10));
        list.add(rect(2, 0, 12, 10));
        let (rects, count) = list.take();
        assert_eq!(count, 1);
        assert_eq!(rects[0], rect(0, 0, 12, 10));
    }

    #[test]
    fn a_move_never_damages_more_than_the_old_and_new_places() {
        for offset in [1, 7, 40, 90, 99, 100, 150] {
            let (old, new) = (
                rect(0, 0, 100, 100),
                rect(offset, offset, offset + 100, offset + 100),
            );
            let mut list = DamageList::new();
            list.add(old);
            list.add(new);
            let (rects, count) = list.take();
            let pieces = &rects[..count];
            let painted: u64 = pieces.iter().map(Rect::area).sum();
            assert!(painted <= old.area() + new.area(), "{offset}: {painted}");
            for (i, a) in pieces.iter().enumerate() {
                assert!(pieces[i + 1..].iter().all(|b| !a.intersects(b)), "{offset}");
            }
            for point in [
                (0, 0),
                (99, 99),
                (offset, offset),
                (offset + 99, offset + 99),
            ] {
                let pixel = rect(point.0, point.1, point.0 + 1, point.1 + 1);
                assert!(
                    pieces.iter().any(|piece| piece.intersects(&pixel)),
                    "{offset} {point:?}"
                );
            }
        }
    }

    #[test]
    fn a_bridging_rect_merges_transitively() {
        let mut list = DamageList::new();
        list.add(rect(0, 0, 10, 10));
        list.add(rect(20, 0, 30, 10));
        list.add(rect(8, 0, 22, 10));
        let (rects, count) = list.take();
        assert_eq!(count, 1);
        assert_eq!(rects[0], rect(0, 0, 30, 10));
    }

    #[test]
    fn overflow_collapses_to_one_bounding_box() {
        let mut list = DamageList::new();
        for i in 0..=MAX_DAMAGE_RECTS as u32 {
            list.add(rect(i * 100, 0, i * 100 + 10, 10));
        }
        let (rects, count) = list.take();
        assert_eq!(count, 1);
        assert_eq!(rects[0], rect(0, 0, MAX_DAMAGE_RECTS as u32 * 100 + 10, 10));
    }

    #[test]
    fn clamp_limits_a_rect_to_the_screen() {
        let clamped = rect(1900, 1000, 2500, 1300).clamp_to(1920, 1080);
        assert_eq!(clamped, rect(1900, 1000, 1920, 1080));
        assert!(rect(3000, 0, 3100, 10).clamp_to(1920, 1080).is_empty());
    }

    fn area(region: &Region) -> u32 {
        region
            .pieces()
            .iter()
            .map(|r| (r.x1 - r.x0) * (r.y1 - r.y0))
            .sum()
    }

    #[test]
    fn subtracting_a_hole_leaves_the_rest_once() {
        let mut region = Region::new(rect(0, 0, 10, 10));
        region.subtract(rect(2, 2, 6, 6));
        assert_eq!(area(&region), 100 - 16);
        for (i, a) in region.pieces().iter().enumerate() {
            assert!(!a.intersects(&rect(2, 2, 6, 6)));
            assert!(region.pieces()[i + 1..].iter().all(|b| !a.intersects(b)));
        }
    }

    #[test]
    fn subtracting_a_cover_empties_the_region() {
        let mut region = Region::new(rect(5, 5, 9, 9));
        region.subtract(rect(0, 0, 20, 20));
        assert!(region.pieces().is_empty());
    }

    #[test]
    fn a_region_out_of_pieces_keeps_more_rather_than_less() {
        let mut region = Region::new(rect(0, 0, 100, 100));
        for i in 0..10 {
            region.subtract(rect(i * 10 + 2, i * 10 + 2, i * 10 + 4, i * 10 + 4));
        }
        assert!(region.pieces().len() <= MAX_PIECES);
        assert!(area(&region) >= 100 * 100 - 10 * 4);
    }
}
