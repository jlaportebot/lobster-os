//! Software mouse cursor: 16x16 1bpp glyphs drawn at the pointer over the
//! finished frame, with the pixels beneath saved for the next move.

use core::sync::atomic::{AtomicU8, Ordering};

use crate::display::fb::FramebufferInfo;

const GLYPH_W: u32 = 16;
const GLYPH_H: u32 = 16;

/// Classic arrow. Hotspot (1,1) — the tip.
const GLYPH_ARROW: [u16; 16] = [
    0b1000000000000000,
    0b1100000000000000,
    0b1110000000000000,
    0b1111000000000000,
    0b1111100000000000,
    0b1111110000000000,
    0b1111111000000000,
    0b1111100000000000,
    0b1110110000000000,
    0b1100011000000000,
    0b1000011000000000,
    0b0000011000000000,
    0b0000110000000000,
    0b0000000000000000,
    0b0000000000000000,
    0b0000000000000000,
];

/// Text I-beam. Hotspot (7,8) — centre of the beam.
const GLYPH_IBEAM: [u16; 16] = [
    0b0000000000000000,
    0b0011111111100000,
    0b0001000000100000,
    0b0001000000100000,
    0b0001000000100000,
    0b0001000000100000,
    0b0001000000100000,
    0b0001000000100000,
    0b0001000000100000,
    0b0001000000100000,
    0b0001000000100000,
    0b0001000000100000,
    0b0001000000100000,
    0b0011111111100000,
    0b0000000000000000,
    0b0000000000000000,
];

/// Busy watch (hourglass). Hotspot (7,7).
const GLYPH_BUSY: [u16; 16] = [
    0b0000000000000000,
    0b0011111111110000,
    0b0010000000100000,
    0b0001000000010000,
    0b0000100000001000,
    0b0000010000010000,
    0b0000001000100000,
    0b0000000111000000,
    0b0000000111000000,
    0b0000001000100000,
    0b0000010000010000,
    0b0000100000001000,
    0b0001000000010000,
    0b0011111111110000,
    0b0000000000000000,
    0b0000000000000000,
];

/// Hand (pointing). Hotspot (10,2) — index fingertip.
const GLYPH_HAND: [u16; 16] = [
    0b0000000000000000,
    0b0000011000000000,
    0b0000111100000000,
    0b0000111100000000,
    0b0011111111000000,
    0b0111111111100000,
    0b1111111111110000,
    0b1111111111110000,
    0b1111111111110000,
    0b1111111111110000,
    0b1111111111110000,
    0b0111111111100000,
    0b0011111111100000,
    0b0001111111000000,
    0b0000011110000000,
    0b0000000000000000,
];

/// Horizontal double-headed arrow. Hotspot (7,7).
const GLYPH_RESIZE_EW: [u16; 16] = [
    0b0000000000000000,
    0b0000000000000000,
    0b0000000000000000,
    0b0000000000000000,
    0b0000000000000000,
    0b0000000000000000,
    0b1110000000000111,
    0b1111111111111111,
    0b1110000000000111,
    0b0000000000000000,
    0b0000000000000000,
    0b0000000000000000,
    0b0000000000000000,
    0b0000000000000000,
    0b0000000000000000,
    0b0000000000000000,
];

/// Vertical double-headed arrow. Hotspot (7,7).
const GLYPH_RESIZE_NS: [u16; 16] = [
    0b0001100000000000,
    0b0011110000000000,
    0b0011000000000000,
    0b0011000000000000,
    0b0011000000000000,
    0b0011000000000000,
    0b0011000000000000,
    0b0011000000000000,
    0b0011000000000000,
    0b0011000000000000,
    0b0011000000000000,
    0b0011000000000000,
    0b0011000000000000,
    0b0011000000000000,
    0b0011110000000000,
    0b0001100000000000,
];

/// Diagonal double-headed arrow (\). Hotspot (7,7).
const GLYPH_RESIZE_NWSE: [u16; 16] = [
    0b1100000000000000,
    0b0110000000000000,
    0b0011000000000000,
    0b0001100000000000,
    0b0000110000000000,
    0b0000011000000000,
    0b0000001100000000,
    0b0000000110000000,
    0b0000000011000000,
    0b0000000001100000,
    0b0000000000110000,
    0b0000000000011000,
    0b0000000000001100,
    0b0000000000000110,
    0b0000000000000111,
    0b0000000000000011,
];

/// Diagonal double-headed arrow (/). Hotspot (7,7).
const GLYPH_RESIZE_NESW: [u16; 16] = [
    0b0000000000000011,
    0b0000000000000111,
    0b0000000000001100,
    0b0000000000011000,
    0b0000000000110000,
    0b0000000001100000,
    0b0000000011000000,
    0b0000000110000000,
    0b0000001100000000,
    0b0000011000000000,
    0b0000110000000000,
    0b0001100000000000,
    0b0011000000000000,
    0b0110000000000000,
    0b1110000000000000,
    0b1100000000000000,
];

/// Cursor shapes (A4.3).
#[derive(Clone, Copy, PartialEq)]
pub enum CursorShape {
    Arrow,
    IBeam,
    Busy,
    Hand,
    ResizeEw,
    ResizeNs,
    ResizeNwse,
    ResizeNesw,
}

impl CursorShape {
    /// Every shape, in discriminant order.
    const ALL: [CursorShape; 8] = [
        CursorShape::Arrow,
        CursorShape::IBeam,
        CursorShape::Busy,
        CursorShape::Hand,
        CursorShape::ResizeEw,
        CursorShape::ResizeNs,
        CursorShape::ResizeNwse,
        CursorShape::ResizeNesw,
    ];

    fn glyph(&self) -> &'static [u16; 16] {
        match self {
            CursorShape::Arrow => &GLYPH_ARROW,
            CursorShape::IBeam => &GLYPH_IBEAM,
            CursorShape::Busy => &GLYPH_BUSY,
            CursorShape::Hand => &GLYPH_HAND,
            CursorShape::ResizeEw => &GLYPH_RESIZE_EW,
            CursorShape::ResizeNs => &GLYPH_RESIZE_NS,
            CursorShape::ResizeNwse => &GLYPH_RESIZE_NWSE,
            CursorShape::ResizeNesw => &GLYPH_RESIZE_NESW,
        }
    }

    /// The point of the glyph that coincides with the pointer, in glyph
    /// pixel coordinates (0..16).
    const fn hotspot(&self) -> (u32, u32) {
        match self {
            CursorShape::Arrow => (1, 1),      // tip
            CursorShape::IBeam => (7, 8),      // centre of the beam
            CursorShape::Busy => (7, 7),       // centre of the watch
            CursorShape::Hand => (10, 2),      // index fingertip
            CursorShape::ResizeEw => (7, 7),   // centre
            CursorShape::ResizeNs => (7, 7),   // centre
            CursorShape::ResizeNwse => (7, 7), // centre
            CursorShape::ResizeNesw => (7, 7), // centre
        }
    }

    /// Short name used by the guest `cursor` diagnostic command.
    pub fn as_str(&self) -> &'static str {
        match self {
            CursorShape::Arrow => "arrow",
            CursorShape::IBeam => "ibeam",
            CursorShape::Busy => "busy",
            CursorShape::Hand => "hand",
            CursorShape::ResizeEw => "resize_ew",
            CursorShape::ResizeNs => "resize_ns",
            CursorShape::ResizeNwse => "resize_nwse",
            CursorShape::ResizeNesw => "resize_nesw",
        }
    }
}

/// The selected shape, as a `CursorShape` discriminant.
static CURSOR_SHAPE: AtomicU8 = AtomicU8::new(CursorShape::Arrow as u8);
static mut CURSOR_SAVED: [u32; (GLYPH_W * GLYPH_H) as usize] = [0; 256];
static mut CURSOR_SAVED_X: u32 = u32::MAX;
static mut CURSOR_SAVED_Y: u32 = u32::MAX;

/// Select the software-cursor shape (idempotent).
pub fn set_cursor_shape(shape: CursorShape) {
    CURSOR_SHAPE.store(shape as u8, Ordering::Relaxed);
}

pub fn cursor_shape() -> CursorShape {
    let index = usize::from(CURSOR_SHAPE.load(Ordering::Relaxed));
    CursorShape::ALL[index % CursorShape::ALL.len()]
}

/// Pointer to the pixel at (`x`, `y`) in the framebuffer, or `None` when it
/// lies outside. Both the save and the restore path address pixels this way,
/// so they always agree on the stored pixel format.
///
/// # Safety
/// Callers must hold the single-threaded render guarantee the compositor
/// runs under, so no other reference to the framebuffer is live.
unsafe fn cursor_pixel_ptr(fb: &FramebufferInfo, x: u32, y: u32) -> Option<*mut u32> {
    if x >= fb.width || y >= fb.height {
        return None;
    }
    // SAFETY: the bounds check above keeps the offset inside the buffer the
    // caller owns under the single-threaded render guarantee.
    Some((fb.virt_addr as *mut u32).add((y * (fb.pitch / 4) + x) as usize))
}

/// Restore the pixels saved under the last drawn cursor.
///
/// The saved words are already in the framebuffer's stored format (they were
/// read raw), so they go back raw: converting them through a colour like
/// `draw_pixel` would swap R and B a second time and leave an exchanged-colour
/// box behind.
pub fn restore_software_cursor(fb: &FramebufferInfo) {
    unsafe {
        let (sx, sy) = (CURSOR_SAVED_X, CURSOR_SAVED_Y);
        if sx == u32::MAX {
            return;
        }
        for row in 0..GLYPH_H {
            for col in 0..GLYPH_W {
                let saved = CURSOR_SAVED[(row * GLYPH_W + col) as usize];
                // SAFETY: `cursor_pixel_ptr` only returns a pointer inside
                // the framebuffer, and the cursor state plus the target are
                // owned by the single compositor thread.
                if let Some(ptr) = cursor_pixel_ptr(fb, sx + col, sy + row) {
                    core::ptr::write_volatile(ptr, saved);
                }
            }
        }
    }
}

/// Draw the software cursor at the current WM cursor position,
/// saving what was beneath it for a later restore. The glyph is drawn so
/// that its hotspot coincides with the pointer (`pointer − hotspot` origin),
/// and the save-under/restore rectangle uses exactly that origin so there
/// are no trails or clipping errors at the screen edges.
pub fn draw_software_cursor(fb: &FramebufferInfo) {
    let (cx, cy) = crate::wm::input::cursor_pos();
    draw_cursor_at(fb, cx, cy);
}

/// The origin (top-left of the glyph's save/draw rectangle) for the cursor
/// at pointer position (`cx`, `cy`), i.e. `pointer − hotspot`, clamped to
/// the framebuffer so no coordinate underflows. The part of the glyph that
/// falls off-screen is simply not drawn; a pointer at (0,0) still shows the
/// arrow (or whatever part of the glyph fits).
pub fn cursor_origin(cx: u32, cy: u32) -> (u32, u32) {
    let (hx, hy) = cursor_hotspot();
    (cx.saturating_sub(hx), cy.saturating_sub(hy))
}

/// The hotspot of the current cursor shape, in glyph pixel coordinates.
pub fn cursor_hotspot() -> (u32, u32) {
    cursor_shape().hotspot()
}

/// Save the pixels under a cursor at (`x`, `y`) and draw its glyph there.
/// `x`/`y` are the pointer position; the glyph is drawn at `pointer −
/// hotspot` and that same rectangle is saved for restore.
fn draw_cursor_at(fb: &FramebufferInfo, x: u32, y: u32) {
    let (ox, oy) = cursor_origin(x, y);
    save_under_cursor(fb, ox, oy);
    draw_cursor_glyph(fb, ox, oy);
}

/// Read (raw, stored format) the pixels a cursor at (`x`, `y`) covers and
/// record that position for `restore_software_cursor`.
fn save_under_cursor(fb: &FramebufferInfo, x: u32, y: u32) {
    for row in 0..GLYPH_H {
        for col in 0..GLYPH_W {
            // SAFETY: `cursor_pixel_ptr` only returns a pointer inside the
            // framebuffer, and the cursor state plus the target are owned by
            // the single compositor thread.
            unsafe {
                let saved = match cursor_pixel_ptr(fb, x + col, y + row) {
                    Some(ptr) => core::ptr::read_volatile(ptr),
                    None => 0,
                };
                CURSOR_SAVED[(row * GLYPH_W + col) as usize] = saved;
            }
        }
    }
    // SAFETY: the cursor state is only touched from the single compositor
    // thread, so recording the position here cannot race.
    unsafe {
        CURSOR_SAVED_X = x;
        CURSOR_SAVED_Y = y;
    }
}

/// Draw the cursor glyph (black outline, white fill) at (`cx`, `cy`), which
/// is the glyph origin (`pointer − hotspot`). Pixels outside the framebuffer
/// are skipped, so the cursor is clipped at the screen edges.
fn draw_cursor_glyph(fb: &FramebufferInfo, cx: u32, cy: u32) {
    let glyph = cursor_shape().glyph();
    for row in 0..GLYPH_H {
        let bits = glyph[row as usize];
        for col in 0..GLYPH_W {
            if (bits << col) & 0x8000 == 0 {
                continue;
            }
            let x = cx + col;
            let y = cy + row;
            if x >= fb.width || y >= fb.height {
                continue;
            }
            // Fill
            crate::display::graphics::draw_pixel(fb, x, y, 0xFFFFFFFF);
            // Outline: right + below neighbors of set bits
            if col + 1 < GLYPH_W && (bits << (col + 1)) & 0x8000 == 0 && x + 1 < fb.width {
                crate::display::graphics::draw_pixel(fb, x + 1, y, 0xFF000000);
            }
            if row + 1 < GLYPH_H
                && (glyph[(row + 1) as usize] << col) & 0x8000 == 0
                && y + 1 < fb.height
            {
                crate::display::graphics::draw_pixel(fb, x, y + 1, 0xFF000000);
            }
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    /// Side of the square surface the software-cursor tests render into.
    const CURSOR_TEST_SIDE: u32 = 64;
    /// Per-axis colour steps of the test background: unequal, so that it
    /// makes a red/blue channel swap visible.
    const BG_RED_PER_X: u32 = 3;
    const BG_GREEN_PER_Y: u32 = 5;
    const BG_BLUE_MIX: u32 = 7;
    /// Opaque alpha byte every test background pixel carries.
    const BG_ALPHA: u32 = 0xFF00_0000;

    fn cursor_test_bg(x: u32, y: u32) -> u32 {
        BG_ALPHA
            | (x * BG_RED_PER_X) << 16
            | (y * BG_GREEN_PER_Y) << 8
            | (x + y * BG_BLUE_MIX) & 0xFF
    }

    #[test]
    fn cursor_restore_returns_exact_background() {
        let _guard = crate::test_support::serial_guard();
        const W: u32 = CURSOR_TEST_SIDE;
        let mut pixels = alloc::vec![0u32; (W * W) as usize];
        for y in 0..W {
            for x in 0..W {
                pixels[(y * W + x) as usize] = cursor_test_bg(x, y);
            }
        }
        let copy = pixels.clone();
        let mut screen = FramebufferInfo::empty();
        screen.width = W;
        screen.height = W;
        // SAFETY: `pixels` holds W*W u32 values and outlives every use of the
        // returned target in this test.
        let fb = unsafe { screen.surface(pixels.as_mut_ptr(), 0, 0, W, W) };

        draw_cursor_at(&fb, 10, 10);
        assert_ne!(pixels, copy, "drawing the cursor must change the surface");

        restore_software_cursor(&fb);
        assert_eq!(pixels, copy);
    }

    #[test]
    fn cursor_clipped_at_right_bottom_edge() {
        let _guard = crate::test_support::serial_guard();
        const W: u32 = CURSOR_TEST_SIDE;
        let mut pixels = alloc::vec![0u32; (W * W) as usize];
        for y in 0..W {
            for x in 0..W {
                pixels[(y * W + x) as usize] = cursor_test_bg(x, y);
            }
        }
        let copy = pixels.clone();
        let mut screen = FramebufferInfo::empty();
        screen.width = W;
        screen.height = W;
        // SAFETY: `pixels` holds W*W u32 values and outlives every use of the
        // returned target in this test.
        let fb = unsafe { screen.surface(pixels.as_mut_ptr(), 0, 0, W, W) };

        // 56 + GLYPH_W/H reaches past the surface, so the cursor is clipped.
        draw_cursor_at(&fb, 56, 56);
        restore_software_cursor(&fb);
        assert_eq!(pixels, copy);
    }
}
