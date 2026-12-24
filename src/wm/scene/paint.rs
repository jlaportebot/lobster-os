//! Painting one damaged rectangle: wallpaper, then every window with its
//! shadow, rounded corners and edge line, bottom-most first, skipping what an
//! opaque window above would paint over anyway.

use super::corners::{self, RADIUS};
use super::region::{Rect, Region};
use super::shadow::Shadow;
use crate::display::fb::FramebufferInfo;
use crate::display::graphics;

/// A line of `color` drawn over the outermost pixels of a window.
#[derive(Clone, Copy, Debug)]
pub struct Edge {
    /// `0xAARRGGBB`; the alpha byte is ignored.
    pub color: u32,
    /// Strength of the line, 0..=255.
    pub alpha: u8,
}

/// One window as it is to be painted.
#[derive(Clone, Copy)]
pub struct WindowView<'a> {
    /// Left edge on screen.
    pub x: u32,
    /// Top edge on screen.
    pub y: u32,
    /// Width of the surface.
    pub w: u32,
    /// Height of the surface.
    pub h: u32,
    /// `w * h` premultiplied pixels in the framebuffer's channel order.
    pub pixels: &'a [u32],
    /// Every pixel of the surface has full alpha.
    pub is_opaque: bool,
    /// Round the corners (not for maximised or snapped windows).
    pub is_rounded: bool,
    /// The line along its border.
    pub edge: Edge,
    /// The shadow it casts.
    pub shadow: &'a Shadow,
}

impl WindowView<'_> {
    fn radius(&self) -> u32 {
        let fits = self.w >= 2 * RADIUS as u32 && self.h >= 2 * RADIUS as u32;
        if self.is_rounded && fits {
            RADIUS as u32
        } else {
            0
        }
    }

    fn bounds(&self) -> Rect {
        Rect::from_xywh(self.x, self.y, self.w, self.h)
    }

    /// The window and its shadow, limited to coordinates on screen.
    fn extent(&self) -> Rect {
        let (left, top, width, height) = self.shadow.extent(self.x, self.y, self.w, self.h);
        let shadow = Rect {
            x0: left.max(0) as u32,
            y0: top.max(0) as u32,
            x1: (left + i64::from(width)).max(0) as u32,
            y1: (top + i64::from(height)).max(0) as u32,
        };
        shadow.union(&self.bounds())
    }

    /// The parts that hide whatever lies beneath: all but the corners.
    fn hiding(&self) -> [Rect; 2] {
        if !self.is_opaque {
            return [Rect::EMPTY; 2];
        }
        let r = self.radius();
        [
            Rect::from_xywh(self.x, self.y + r, self.w, self.h - 2 * r),
            Rect::from_xywh(self.x + r, self.y, self.w - 2 * r, self.h),
        ]
    }
}

/// The part of `area` not hidden by any of `above`.
fn visible(area: Rect, above: &[WindowView]) -> Region {
    let mut region = Region::new(area);
    for window in above {
        for hole in window.hiding() {
            region.subtract(hole);
        }
    }
    region
}

fn overlap(a: Rect, b: Rect) -> Rect {
    Rect {
        x0: a.x0.max(b.x0),
        y0: a.y0.max(b.y0),
        x1: a.x1.min(b.x1),
        y1: a.y1.min(b.y1),
    }
}

fn clipped(target: &FramebufferInfo, rect: Rect) -> FramebufferInfo {
    target.clipped(rect.x0, rect.y0, rect.x1, rect.y1)
}

/// Repaint the clip rectangle of `target`: `background` wherever no window
/// hides it, then the `windows`, given bottom-most first.
pub fn compose(
    target: &FramebufferInfo,
    windows: &[WindowView],
    background: &mut dyn FnMut(&FramebufferInfo),
) {
    let damage = Rect {
        x0: target.clip_x0,
        y0: target.clip_y0,
        x1: target.clip_x1,
        y1: target.clip_y1,
    };
    for &piece in visible(damage, windows).pieces() {
        background(&clipped(target, piece));
    }
    for (index, window) in windows.iter().enumerate() {
        let area = overlap(damage, window.extent());
        if area.is_empty() {
            continue;
        }
        let region = visible(area, &windows[index + 1..]);
        for &piece in region.pieces() {
            paint_window(&clipped(target, piece), piece, window);
        }
    }
}

/// Shadow (only where the window does not hide it), surface, edge line.
fn paint_window(target: &FramebufferInfo, piece: Rect, window: &WindowView) {
    let mut around = Region::new(piece);
    for hole in window.hiding() {
        around.subtract(hole);
    }
    for &part in around.pieces() {
        window.shadow.draw(
            &clipped(target, part),
            window.x,
            window.y,
            window.w,
            window.h,
        );
    }
    if piece.intersects(&window.bounds()) {
        draw_surface(target, window);
        draw_edge(target, window);
    }
}

/// Copy the surface's rows, blending the corner and translucent pixels.
fn draw_surface(target: &FramebufferInfo, window: &WindowView) {
    let radius = window.radius();
    let first = target.clip_y0.saturating_sub(window.y);
    let last = target.clip_y1.saturating_sub(window.y).min(window.h);
    for row in first..last {
        let start = row as usize * window.w as usize;
        let line = &window.pixels[start..start + window.w as usize];
        let from_edge = row.min(window.h - 1 - row);
        let y = window.y + row;
        if from_edge < radius {
            draw_corner_row(target, window, y, line, &corners::FILL[from_edge as usize]);
        } else {
            draw_run(target, window.x, y, line, window.is_opaque);
        }
    }
}

fn draw_run(target: &FramebufferInfo, x: u32, y: u32, line: &[u32], is_opaque: bool) {
    if is_opaque {
        graphics::blit_stored(target, x, y, line, line.len() as u32, 1);
    } else {
        graphics::composite_row(target, x, y, line);
    }
}

/// A row crossing two corners: masked ends around a plain middle.
fn draw_corner_row(
    target: &FramebufferInfo,
    window: &WindowView,
    y: u32,
    line: &[u32],
    coverage: &[u8; RADIUS],
) {
    let right = line.len() - RADIUS;
    let mirrored = mirror(coverage);
    graphics::composite_covered(target, window.x, y, &line[..RADIUS], coverage);
    let x = window.x + RADIUS as u32;
    draw_run(target, x, y, &line[RADIUS..right], window.is_opaque);
    let x = window.x + right as u32;
    graphics::composite_covered(target, x, y, &line[right..], &mirrored);
}

fn mirror(coverage: &[u8; RADIUS]) -> [u8; RADIUS] {
    let mut mirrored = *coverage;
    mirrored.reverse();
    mirrored
}

/// The one-pixel line that separates a window from what is behind it.
fn draw_edge(target: &FramebufferInfo, window: &WindowView) {
    let (x, y, w, h) = (window.x, window.y, window.w, window.h);
    let Edge { color, alpha } = window.edge;
    let r = window.radius();
    if alpha == 0 || w < 2 || h < 2 {
        return;
    }
    let line = |x, y, w, h| graphics::blend_rect(target, x, y, w, h, color, alpha);
    line(x + r, y, w - 2 * r, 1);
    line(x + r, y + h - 1, w - 2 * r, 1);
    let inset = r.max(1);
    line(x, y + inset, 1, h - 2 * inset);
    line(x + w - 1, y + inset, 1, h - 2 * inset);
    if r > 0 {
        draw_edge_corners(target, window);
    }
}

fn draw_edge_corners(target: &FramebufferInfo, window: &WindowView) {
    let Edge { color, alpha } = window.edge;
    for (row, coverage) in corners::EDGE.iter().enumerate() {
        let scaled = coverage.map(|c| ((u32::from(c) * u32::from(alpha) + 127) / 255) as u8);
        let mirrored = mirror(&scaled);
        let top = window.y + row as u32;
        let bottom = window.y + window.h - 1 - row as u32;
        let right = window.x + window.w - RADIUS as u32;
        for y in [top, bottom] {
            graphics::draw_alpha_row(target, window.x, y, &scaled, color);
            graphics::draw_alpha_row(target, right, y, &mirrored, color);
        }
    }
}
