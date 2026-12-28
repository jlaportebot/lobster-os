//! Whole-frame checks of [`super::paint::compose`].

use alloc::vec::Vec;

use super::paint::{compose, Edge, WindowView};
use super::region::{DamageList, Rect};
use super::shadow::{self, Shadow};
use crate::display::fb::FramebufferInfo;
use crate::display::graphics::{self, fx};

const SCREEN_W: u32 = 320;
const SCREEN_H: u32 = 240;
const STEPS: u32 = 300;

#[derive(Clone)]
struct Window {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    pixels: Vec<u32>,
    is_opaque: bool,
    is_rounded: bool,
    /// Drawn at this size and opacity, as an animation does.
    shown: (u32, u32),
    alpha: u8,
}

/// A small deterministic generator, so failures repeat.
struct Rng(u32);

impl Rng {
    fn below(&mut self, limit: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 % limit
    }

    fn window(&mut self) -> Window {
        let (w, h) = (24 + self.below(150), 24 + self.below(110));
        let color = fx(0xFF00_0000 | self.below(0x00FF_FFFF));
        let is_opaque = self.below(4) != 0;
        let mut pixels = alloc::vec![color; (w * h) as usize];
        if !is_opaque {
            // Half-transparent premultiplied pixels in the middle.
            let half = 0x8000_0000 | ((color >> 1) & 0x007F_7F7F);
            let third = pixels.len() / 3;
            pixels[third..2 * third].fill(half);
        }
        let is_animating = self.below(4) == 0;
        let shown = if is_animating {
            (w - self.below(w / 2), h - self.below(h / 2))
        } else {
            (w, h)
        };
        let alpha = if is_animating {
            self.below(256) as u8
        } else {
            255
        };
        Window {
            shown,
            alpha,
            x: self.below(SCREEN_W - 20),
            y: self.below(SCREEN_H - 20),
            w,
            h,
            pixels,
            is_opaque,
            is_rounded: self.below(3) != 0,
        }
    }
}

fn wallpaper(target: &FramebufferInfo) {
    for y in target.clip_y0..target.clip_y1 {
        for x in target.clip_x0..target.clip_x1 {
            graphics::draw_pixel(target, x, y, 0xFF00_0000 | (x << 16) | (y << 8) | 0x80);
        }
    }
}

fn paint(back: &mut [u32], rect: Rect, windows: &[Window], shadows: &(Shadow, Shadow)) {
    let screen = FramebufferInfo::empty();
    // SAFETY: `back` holds SCREEN_W*SCREEN_H pixels and outlives `target`.
    let target = unsafe { screen.surface(back.as_mut_ptr(), 0, 0, SCREEN_W, SCREEN_H) };
    let target = target.clipped(rect.x0, rect.y0, rect.x1, rect.y1);
    let views: Vec<WindowView> = windows
        .iter()
        .enumerate()
        .map(|(index, window)| view(window, index + 1 == windows.len(), shadows))
        .collect();
    compose(&target, &views, &mut wallpaper);
}

fn view<'a>(window: &'a Window, is_top: bool, shadows: &'a (Shadow, Shadow)) -> WindowView<'a> {
    WindowView {
        x: window.x,
        y: window.y,
        w: window.shown.0,
        h: window.shown.1,
        source: (window.w, window.h),
        stride: window.w,
        alpha: window.alpha,
        pixels: &window.pixels,
        is_opaque: window.is_opaque,
        is_rounded: window.is_rounded,
        edge: Edge {
            color: 0x00FF_FFFF,
            alpha: 60,
        },
        shadow: if is_top { &shadows.0 } else { &shadows.1 },
    }
}

fn extent(window: &Window) -> Rect {
    shadow::damage_extent(window.x, window.y, window.shown.0, window.shown.1)
}

/// Open, move, close or raise one window; return the screen area to damage.
fn mutate(rng: &mut Rng, windows: &mut Vec<Window>, damage: &mut DamageList) {
    // The focus (top) shadow changes with the stack: damage old and new top.
    let top = |windows: &[Window], damage: &mut DamageList| {
        if let Some(window) = windows.last() {
            damage.add(extent(window));
        }
    };
    top(windows, damage);
    let choice = rng.below(4);
    if windows.is_empty() || (choice == 0 && windows.len() < 6) {
        windows.push(rng.window());
    } else {
        let index = rng.below(windows.len() as u32) as usize;
        damage.add(extent(&windows[index]));
        match choice {
            1 => drop(windows.remove(index)),
            2 => {
                let window = windows.remove(index);
                windows.push(window);
            }
            _ => {
                windows[index].x = rng.below(SCREEN_W - 20);
                windows[index].y = rng.below(SCREEN_H - 20);
                damage.add(extent(&windows[index]));
            }
        }
    }
    top(windows, damage);
}

#[test]
fn incremental_repaints_equal_a_full_repaint() {
    let shadows = (Shadow::new(shadow::FOCUSED), Shadow::new(shadow::UNFOCUSED));
    let full = Rect::from_xywh(0, 0, SCREEN_W, SCREEN_H);
    let mut rng = Rng(0x2545_F491);
    let mut windows = Vec::new();
    let mut back = alloc::vec![0u32; (SCREEN_W * SCREEN_H) as usize];
    paint(&mut back, full, &windows, &shadows);
    for step in 0..STEPS {
        let mut damage = DamageList::new();
        mutate(&mut rng, &mut windows, &mut damage);
        let (rects, count) = damage.take();
        for rect in &rects[..count] {
            paint(
                &mut back,
                rect.clamp_to(SCREEN_W, SCREEN_H),
                &windows,
                &shadows,
            );
        }
        let mut fresh = alloc::vec![0u32; back.len()];
        paint(&mut fresh, full, &windows, &shadows);
        let wrong = back.iter().zip(&fresh).position(|(a, b)| a != b);
        assert_eq!(wrong, None, "step {step}: pixel index differs");
    }
}

#[test]
fn skipping_hidden_pixels_does_not_change_the_picture() {
    let shadows = (Shadow::new(shadow::FOCUSED), Shadow::new(shadow::UNFOCUSED));
    let full = Rect::from_xywh(0, 0, SCREEN_W, SCREEN_H);
    let mut rng = Rng(77);
    for _ in 0..50 {
        let mut windows: Vec<Window> = (0..5).map(|_| rng.window()).collect();
        let mut culled = alloc::vec![0u32; (SCREEN_W * SCREEN_H) as usize];
        paint(&mut culled, full, &windows, &shadows);
        // The same pixels, but no window claims to hide anything.
        windows.iter_mut().for_each(|w| w.is_opaque = false);
        // (Faded windows hide nothing in either picture.)
        let mut plain = alloc::vec![0u32; culled.len()];
        paint(&mut plain, full, &windows, &shadows);
        assert!(culled == plain);
    }
}

#[test]
fn the_corner_pixel_shows_the_background_and_the_middle_the_window() {
    let shadows = (Shadow::new(shadow::FOCUSED), Shadow::new(shadow::UNFOCUSED));
    let mut window = Rng(3).window();
    (window.x, window.y, window.w, window.h) = (60, 60, 100, 80);
    (window.shown, window.alpha) = ((100, 80), 255);
    window.pixels = alloc::vec![fx(0xFF00_FF00); 8000];
    (window.is_opaque, window.is_rounded) = (true, true);
    let mut back = alloc::vec![0u32; (SCREEN_W * SCREEN_H) as usize];
    let full = Rect::from_xywh(0, 0, SCREEN_W, SCREEN_H);
    paint(&mut back, full, core::slice::from_ref(&window), &shadows);
    let at = |x: u32, y: u32| back[(y * SCREEN_W + x) as usize];
    assert_eq!(at(100, 100), fx(0xFF00_FF00));
    assert_ne!(at(60, 60), at(100, 100));
    dump(&back, "window.ppm");
}

/// Write the frame as a PPM into `$LOBSTER_RENDER_DIR`, to be looked at.
fn dump(back: &[u32], name: &str) {
    let Ok(dir) = std::env::var("LOBSTER_RENDER_DIR") else {
        return;
    };
    let mut out = std::format!("P6 {SCREEN_W} {SCREEN_H} 255\n").into_bytes();
    for pixel in back {
        out.extend_from_slice(&pixel.to_le_bytes()[..3]);
    }
    std::fs::write(std::path::Path::new(&dir).join(name), out).expect("write PPM");
}
