//! Soft window shadows, blurred once into a nine-patch and stretched to any
//! window size.

use alloc::vec::Vec;

use super::corners;
use super::region::Rect;
use crate::display::fb::FramebufferInfo;
use crate::display::graphics;

const SHADOW_COLOR: u32 = 0xFF00_0000;
const FULL: u32 = 255;
/// Box-blur passes; three are a close match for a Gaussian.
const BLUR_PASSES: usize = 3;
/// Width of the largest patch.
const MAX_SIDE: usize = 2 * (2 * FOCUSED.spread as usize + corners::RADIUS) + 1;

/// Shape of a shadow.
#[derive(Clone, Copy, Debug)]
pub struct Style {
    /// How far the blur reaches beyond the window on each side (a multiple
    /// of the number of blur passes).
    pub spread: u32,
    /// How far the light drops the shadow below the window.
    pub drop: u32,
    /// Darkness under the middle of the window, 0..=255.
    pub strength: u8,
}

/// The shadow of the window that has the focus.
pub const FOCUSED: Style = Style {
    spread: 24,
    drop: 9,
    strength: 120,
};

/// The flatter shadow of every other window.
pub const UNFOCUSED: Style = Style {
    spread: 15,
    drop: 4,
    strength: 75,
};

/// The screen area to repaint when the window at `x,y` sized `w,h` changes:
/// the window and the larger of its two shadows.
#[must_use]
pub fn damage_extent(x: u32, y: u32, w: u32, h: u32) -> Rect {
    let spread = FOCUSED.spread;
    Rect {
        x0: x.saturating_sub(spread),
        y0: y.saturating_sub(spread - FOCUSED.drop),
        x1: x.saturating_add(w + spread),
        y1: y.saturating_add(h + spread + FOCUSED.drop),
    }
}

/// The blurred patch: `tile` pixels of each corner, one stretched row and
/// column between them.
pub struct Shadow {
    style: Style,
    tile: usize,
    side: usize,
    alpha: Vec<u8>,
}

impl Shadow {
    /// Blur the shadow of a rounded window in `style`.
    #[must_use]
    pub fn new(style: Style) -> Self {
        let spread = style.spread as usize;
        let tile = 2 * spread + corners::RADIUS;
        let side = 2 * tile + 1;
        let mut alpha = rounded_square(side, spread);
        let mut scratch = alloc::vec![0u8; side * side];
        let radius = spread / BLUR_PASSES;
        for _ in 0..BLUR_PASSES {
            blur_pass(&alpha, &mut scratch, side, radius, (1, side));
            blur_pass(&scratch, &mut alpha, side, radius, (side, 1));
        }
        for value in &mut alpha {
            let scaled = u32::from(*value) * u32::from(style.strength);
            *value = ((scaled + FULL / 2) / FULL) as u8;
        }
        Self {
            style,
            tile,
            side,
            alpha,
        }
    }

    /// Where the shadow of the window at `x,y` of size `w,h` lies, as
    /// `(left, top, width, height)`; left and top may be off screen.
    #[must_use]
    pub fn extent(&self, x: u32, y: u32, w: u32, h: u32) -> (i64, i64, u32, u32) {
        let spread = i64::from(self.style.spread);
        (
            i64::from(x) - spread,
            i64::from(y) + i64::from(self.style.drop) - spread,
            w + 2 * self.style.spread,
            h + 2 * self.style.spread,
        )
    }

    /// Darkness at `(col, row)` of a shadow `width` by `height`.
    #[cfg(test)]
    fn sample(&self, col: u32, row: u32, width: u32, height: u32) -> u8 {
        self.alpha[self.patch_index(row, height) * self.side + self.patch_index(col, width)]
    }

    /// The patch row or column that stands for `index` of `len`.
    fn patch_index(&self, index: u32, len: u32) -> usize {
        let (index, len) = (index as usize, len as usize);
        if index < len / 2 {
            index.min(self.tile)
        } else {
            self.side - 1 - (len - 1 - index).min(self.tile)
        }
    }

    /// Darken `target` with the shadow of the window at `x,y` sized `w,h`,
    /// at `fade` out of 255 of its strength.
    pub fn draw(&self, target: &FramebufferInfo, (x, y, w, h): (u32, u32, u32, u32), fade: u8) {
        let (left, top, width, height) = self.extent(x, y, w, h);
        let first = (i64::from(target.clip_y0) - top).clamp(0, i64::from(height));
        let last = (i64::from(target.clip_y1) - top).clamp(0, i64::from(height));
        for row in first as u32..last as u32 {
            let line_y = (top + i64::from(row)) as u32;
            let start = self.patch_index(row, height) * self.side;
            let patch = &self.alpha[start..][..self.side];
            if u32::from(fade) == FULL {
                self.draw_row(target, (left, line_y), width, patch);
            } else {
                let mut faded = [0u8; MAX_SIDE];
                for (out, &value) in faded.iter_mut().zip(patch) {
                    *out = ((u32::from(value) * u32::from(fade) + FULL / 2) / FULL) as u8;
                }
                self.draw_row(target, (left, line_y), width, &faded[..self.side]);
            }
        }
    }

    /// One row: the left corner tile, the stretched middle, the right tile.
    fn draw_row(&self, target: &FramebufferInfo, at: (i64, u32), width: u32, patch: &[u8]) {
        let (left, y) = at;
        let head = self.tile.min(width as usize / 2);
        let tail = self.tile.min(width as usize - head);
        let middle = width as usize - head - tail;
        coverage_run(target, left, y, &patch[..head]);
        let tail_x = left + (width as usize - tail) as i64;
        coverage_run(target, tail_x, y, &patch[self.side - tail..]);
        let start = (left + head as i64).max(0);
        let end = (left + (head + middle) as i64).max(0);
        let strength = patch[self.tile];
        if end > start && strength > 0 {
            let run = (end - start) as u32;
            graphics::blend_rect(target, start as u32, y, run, 1, SHADOW_COLOR, strength);
        }
    }
}

/// Black with per-pixel strength, starting at a column that may be negative.
fn coverage_run(target: &FramebufferInfo, x: i64, y: u32, coverage: &[u8]) {
    let hidden = (-x).clamp(0, coverage.len() as i64) as usize;
    let start = (x + hidden as i64).max(0) as u32;
    graphics::draw_alpha_row(target, start, y, &coverage[hidden..], SHADOW_COLOR);
}

/// Coverage of a rounded square that leaves `margin` pixels on every side.
fn rounded_square(side: usize, margin: usize) -> Vec<u8> {
    let mut mask = alloc::vec![0u8; side * side];
    let inner = side - 2 * margin;
    for row in 0..inner {
        for col in 0..inner {
            let (dx, dy) = (col.min(inner - 1 - col), row.min(inner - 1 - row));
            let covered = if dx < corners::RADIUS && dy < corners::RADIUS {
                corners::FILL[dy][dx]
            } else {
                FULL as u8
            };
            mask[(row + margin) * side + col + margin] = covered;
        }
    }
    mask
}

/// A box blur of `radius` along one axis: `steps.0` is the distance between
/// neighbours, `steps.1` between lines. Outside the buffer counts as clear.
fn blur_pass(src: &[u8], dst: &mut [u8], side: usize, radius: usize, steps: (usize, usize)) {
    let (along, across) = steps;
    let window = (2 * radius + 1) as u32;
    for line in 0..side {
        let at = |i: usize| u32::from(src[line * across + i * along]);
        let mut sum: u32 = (0..radius.min(side)).map(at).sum();
        for i in 0..side {
            if i + radius < side {
                sum += at(i + radius);
            }
            if i > radius {
                sum -= at(i - radius - 1);
            }
            dst[line * across + i * along] = ((sum + window / 2) / window) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u32 = 300;
    const H: u32 = 200;

    fn size(shadow: &Shadow) -> (u32, u32) {
        let (_, _, w, h) = shadow.extent(100, 100, W, H);
        (w, h)
    }

    #[test]
    fn the_shadow_fades_from_the_middle_to_nothing() {
        let shadow = Shadow::new(FOCUSED);
        let (w, h) = size(&shadow);
        assert_eq!(shadow.sample(w / 2, h / 2, w, h), FOCUSED.strength);
        assert_eq!(shadow.sample(0, 0, w, h), 0);
        let across: Vec<u8> = (0..w / 2).map(|x| shadow.sample(x, h / 2, w, h)).collect();
        assert!(across.windows(2).all(|p| p[0] <= p[1]), "{across:?}");
        // Soft: no step between neighbours is large.
        assert!(across.windows(2).all(|p| p[1] - p[0] <= 6), "{across:?}");
    }

    #[test]
    fn the_stretched_patch_is_symmetric() {
        let shadow = Shadow::new(UNFOCUSED);
        let (w, h) = size(&shadow);
        for (x, y) in [(3, 7), (20, 40), (w / 2, 2), (1, h / 2)] {
            assert_eq!(shadow.sample(x, y, w, h), shadow.sample(w - 1 - x, y, w, h));
            assert_eq!(shadow.sample(x, y, w, h), shadow.sample(x, h - 1 - y, w, h));
        }
    }

    #[test]
    fn drawing_reaches_past_the_window_and_survives_the_screen_edge() {
        let shadow = Shadow::new(FOCUSED);
        let (w, h) = (120u32, 100u32);
        let mut pixels = alloc::vec![0xFFFF_FFFFu32; (w * h) as usize];
        let screen = FramebufferInfo::empty();
        // SAFETY: `pixels` holds w*h entries and outlives `target`.
        let target = unsafe { screen.surface(pixels.as_mut_ptr(), 0, 0, w, h) };
        shadow.draw(&target, (0, 0, 60, 50), 255);
        assert_ne!(pixels[(30 * w + 65) as usize], 0xFFFF_FFFF);
        assert_ne!(pixels[(55 * w + 30) as usize], 0xFFFF_FFFF);
        assert_eq!(pixels[(99 * w + 119) as usize], 0xFFFF_FFFF);
    }
}
