//! Integer gradient row computation.
//!
//! Pure integer maths — no f32, no 1920-pixel cap. Used by every wallpaper
//! paint path via [`stored_row`] in the parent module.

use super::Preset;

/// Gradient colour (`0xAARRGGBB`) of the wallpaper on screen row `y`.
///
/// Linearly interpolates each channel between `preset.top` and
/// `preset.bottom` over `screen_h` scanlines. All arithmetic is integer;
/// the result rounds toward zero, matching the legacy f32 paint paths
/// within one LSB.
#[must_use]
pub fn row_color(preset: &Preset, y: u32, screen_h: u32) -> u32 {
    let span = screen_h.max(1);
    let yy = y.min(span);
    let channel = |shift: u32| {
        let top = (preset.top >> shift) & 0xFF;
        let bottom = (preset.bottom >> shift) & 0xFF;
        (top * (span - yy) + bottom * yy) / span
    };
    0xFF00_0000 | (channel(16) << 16) | (channel(8) << 8) | channel(0)
}
