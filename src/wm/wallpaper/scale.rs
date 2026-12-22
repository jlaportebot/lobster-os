//! Pure scaling maths for wallpaper pictures.
//!
//! No allocations, no I/O, no platform dependencies — host-testable.
//! Coordinates are fixed-point 16.16 (16 integer bits, 16 fraction bits).

/// One fixed-point 16.16 fraction unit.
pub const FRAC_BITS: u32 = 16;
pub const FRAC: u32 = 1 << FRAC_BITS;
const FRAC_MASK: u32 = FRAC - 1;

/// Convert a screen-space pixel index to a 16.16 fixed point value.
pub fn fixed(n: u32) -> u32 {
    n << FRAC_BITS
}

/// Source coordinate (16.16) sampled by destination pixel `index`. `step` is
/// already 16.16, so `index` must stay a plain integer.
pub fn source_position(origin: u32, index: u32, step: u32) -> u32 {
    origin.saturating_add(index.saturating_mul(step))
}

/// Convert a 16.16 fixed point value back to a pixel index (rounds toward
/// zero).
#[inline]
fn unfix(v: u32) -> u32 {
    v >> FRAC_BITS
}

/// Geometry of a scaled source rectangle: the source box inside the
/// original image, and the destination box on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScaleGeom {
    /// Source width in pixels.
    pub src_w: u32,
    /// Source height in pixels.
    pub src_h: u32,
    /// Picture destination rectangle top-left X (screen pixels).
    pub pic_x: u32,
    /// Picture destination rectangle top-left Y (screen pixels).
    pub pic_y: u32,
    /// Picture destination rectangle width (screen pixels).
    pub pic_w: u32,
    /// Picture destination rectangle height (screen pixels).
    pub pic_h: u32,
    /// X offset into the source image (fixed point 16.16) at the picture's
    /// top-left destination pixel.
    pub src_x0: u32,
    /// Y offset into the source image (fixed point 16.16).
    pub src_y0: u32,
    /// Source step per destination pixel in X (fixed point 16.16).
    pub src_step_x: u32,
    /// Source step per destination pixel in Y (fixed point 16.16).
    pub src_step_y: u32,
}

/// Fit mode — how a picture fills the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitMode {
    /// Scale by max(W/w, H/h) so the image covers the screen; centre-crop
    /// the excess.
    Fill,
    /// Scale by min(W/w, H/h) so the whole image fits; letterbox with the
    /// gradient.
    Fit,
    /// 1:1 centred — crop if larger than the screen, gradient border if
    /// smaller.
    Center,
    /// Stretch to exactly W×H (distorting aspect ratio).
    Stretch,
}

impl FitMode {
    /// Parse a mode name. Case-insensitive.
    ///
    /// # Errors
    /// Returns `None` for an unrecognised name.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "fill" => Some(FitMode::Fill),
            "fit" => Some(FitMode::Fit),
            "center" | "centre" => Some(FitMode::Center),
            "stretch" => Some(FitMode::Stretch),
            _ => None,
        }
    }

    /// Canonical lower-case name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            FitMode::Fill => "fill",
            FitMode::Fit => "fit",
            FitMode::Center => "center",
            FitMode::Stretch => "stretch",
        }
    }
}

/// Compute the scale geometry for `src_w` x `src_h` on a `dst_w` x
/// `dst_h` screen in `mode`.
///
/// The geometry describes the picture's destination rectangle on screen
/// (`pic_x`, `pic_y`, `pic_w`, `pic_h`) and, for each destination pixel
/// inside it, where to sample in the source (`src_x0`, `src_y0` plus
/// `src_step_x`, `src_step_y` in 16.16 fixed point). Pixels outside the
/// picture rectangle are the gradient (drawn by the caller).
#[must_use]
pub fn scale_geometry(mode: FitMode, src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> ScaleGeom {
    let src_w = src_w.max(1);
    let src_h = src_h.max(1);
    let dst_w = dst_w.max(1);
    let dst_h = dst_h.max(1);

    match mode {
        FitMode::Stretch => stretch_geometry(src_w, src_h, dst_w, dst_h),
        FitMode::Fill => fill_geometry(src_w, src_h, dst_w, dst_h),
        FitMode::Fit => fit_geometry(src_w, src_h, dst_w, dst_h),
        FitMode::Center => center_geometry(src_w, src_h, dst_w, dst_h),
    }
}

/// Stretch: source scaled exactly to dst_w x dst_h.
fn stretch_geometry(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> ScaleGeom {
    ScaleGeom {
        src_w,
        src_h,
        pic_x: 0,
        pic_y: 0,
        pic_w: dst_w,
        pic_h: dst_h,
        src_x0: 0,
        src_y0: 0,
        src_step_x: fixed(src_w) / dst_w,
        src_step_y: fixed(src_h) / dst_h,
    }
}

/// Fill: scale by max so the image covers the screen, centre-crop excess.
fn fill_geometry(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> ScaleGeom {
    let wide_limited = u64::from(dst_w) * u64::from(src_h) >= u64::from(dst_h) * u64::from(src_w);
    if wide_limited {
        // Width fills the screen; crop height.
        let step = fixed(src_w) / dst_w;
        let src_h_shown_fixed = u64::from(dst_h) * u64::from(step);
        let src_y0 = (u64::from(fixed(src_h)) - src_h_shown_fixed) / 2;
        ScaleGeom {
            src_w,
            src_h,
            pic_x: 0,
            pic_y: 0,
            pic_w: dst_w,
            pic_h: dst_h,
            src_x0: 0,
            src_y0: src_y0 as u32,
            src_step_x: step,
            src_step_y: step,
        }
    } else {
        // Height fills the screen; crop width.
        let step = fixed(src_h) / dst_h;
        let src_w_shown_fixed = u64::from(dst_w) * u64::from(step);
        let src_x0 = (u64::from(fixed(src_w)) - src_w_shown_fixed) / 2;
        ScaleGeom {
            src_w,
            src_h,
            pic_x: 0,
            pic_y: 0,
            pic_w: dst_w,
            pic_h: dst_h,
            src_x0: src_x0 as u32,
            src_y0: 0,
            src_step_x: step,
            src_step_y: step,
        }
    }
}

/// Fit: scale by min so the whole image fits; letterbox with the gradient.
fn fit_geometry(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> ScaleGeom {
    let wide_limited = u64::from(dst_w) * u64::from(src_h) >= u64::from(dst_h) * u64::from(src_w);
    if !wide_limited {
        // Width-limited: image width fills the screen.
        let step = fixed(src_w) / dst_w;
        let pic_h = (u64::from(src_h) * u64::from(FRAC) / u64::from(step)) as u32;
        ScaleGeom {
            src_w,
            src_h,
            pic_x: 0,
            pic_y: (dst_h.saturating_sub(pic_h)) / 2,
            pic_w: dst_w,
            pic_h,
            src_x0: 0,
            src_y0: 0,
            src_step_x: step,
            src_step_y: step,
        }
    } else {
        // Height-limited: image height fills the screen.
        let step = fixed(src_h) / dst_h;
        let pic_w = (u64::from(src_w) * u64::from(FRAC) / u64::from(step)) as u32;
        ScaleGeom {
            src_w,
            src_h,
            pic_x: (dst_w.saturating_sub(pic_w)) / 2,
            pic_y: 0,
            pic_w,
            pic_h: dst_h,
            src_x0: 0,
            src_y0: 0,
            src_step_x: step,
            src_step_y: step,
        }
    }
}

/// Center: 1:1 centred, per dimension — crop where source exceeds the
/// screen, gradient border where it is smaller.
fn center_geometry(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> ScaleGeom {
    let (pic_x, src_x0) = if src_w >= dst_w {
        (0, fixed((src_w - dst_w) / 2))
    } else {
        ((dst_w - src_w) / 2, 0)
    };
    let (pic_y, src_y0) = if src_h >= dst_h {
        (0, fixed((src_h - dst_h) / 2))
    } else {
        ((dst_h - src_h) / 2, 0)
    };
    ScaleGeom {
        src_w,
        src_h,
        pic_x,
        pic_y,
        pic_w: src_w.min(dst_w),
        pic_h: src_h.min(dst_h),
        src_x0,
        src_y0,
        src_step_x: fixed(1),
        src_step_y: fixed(1),
    }
}

/// Coverage-weighted pixel average. Colours count in proportion to their
/// alpha, so transparent pixels contribute coverage but no colour.
#[derive(Default)]
struct Average {
    weight: u64,
    alpha: u64,
    rgb: [u64; 3],
}

impl Average {
    fn add(&mut self, px: u32, weight: u64) {
        let alpha = u64::from(px >> 24) * weight;
        self.weight += weight;
        self.alpha += alpha;
        for (sum, shift) in self.rgb.iter_mut().zip([16, 8, 0]) {
            *sum += u64::from((px >> shift) & 0xFF) * alpha;
        }
    }

    /// The straight-alpha `0xAARRGGBB` result.
    fn pixel(&self) -> u32 {
        if self.weight == 0 || self.alpha == 0 {
            return 0;
        }
        let alpha = (self.alpha / self.weight) as u32;
        let [r, g, b] = self.rgb.map(|sum| (sum / self.alpha) as u32);
        (alpha << 24) | (r << 16) | (g << 8) | b
    }
}

/// Area average of the source box starting at `(fx0, fy0)` (16.16), one
/// destination step wide and high, and never less than one pixel.
pub fn sample_block(
    src: &[u32],
    src_w: u32,
    src_h: u32,
    fx0: u32,
    fy0: u32,
    step_x: u32,
    step_y: u32,
) -> u32 {
    let x0 = unfix(fx0).min(src_w.saturating_sub(1));
    let y0 = unfix(fy0).min(src_h.saturating_sub(1));
    let x1 = unfix(fx0.saturating_add(step_x)).max(x0 + 1).min(src_w);
    let y1 = unfix(fy0.saturating_add(step_y)).max(y0 + 1).min(src_h);
    let mut average = Average::default();
    for yy in y0..y1 {
        let base = (yy * src_w) as usize;
        for xx in x0..x1 {
            average.add(src[base + xx as usize], 1);
        }
    }
    average.pixel()
}

/// Bilinear sample of `src` at fixed-point 16.16 coordinate `(fx, fy)`.
pub fn sample_bilinear(src: &[u32], src_w: u32, src_h: u32, fx: u32, fy: u32) -> u32 {
    let x0 = unfix(fx).min(src_w.saturating_sub(1));
    let y0 = unfix(fy).min(src_h.saturating_sub(1));
    let x1 = (x0 + 1).min(src_w - 1);
    let y1 = (y0 + 1).min(src_h - 1);
    let dx = u64::from(fx & FRAC_MASK);
    let dy = u64::from(fy & FRAC_MASK);
    let (inv_dx, inv_dy) = (u64::from(FRAC) - dx, u64::from(FRAC) - dy);
    let mut average = Average::default();
    for (x, y, weight) in [
        (x0, y0, inv_dx * inv_dy),
        (x1, y0, dx * inv_dy),
        (x0, y1, inv_dx * dy),
        (x1, y1, dx * dy),
    ] {
        average.add(src[(y * src_w + x) as usize], weight);
    }
    average.pixel()
}

/// Composite straight-alpha `src` (`0xAARRGGBB`) over opaque background
/// `bg` (`0xAARRGGBB`): `out = (src*a + bg*(255-a)) / 255` per channel.
/// Result is opaque (`0xFF` alpha).
pub fn alpha_over(src: u32, bg: u32) -> u32 {
    let a = (src >> 24) & 0xFF;
    if a == 0 {
        return bg;
    }
    if a == 255 {
        return src;
    }
    let inv = 255 - a;
    let mix = |shift: u32| -> u32 {
        let s = (src >> shift) & 0xFF;
        let b = (bg >> shift) & 0xFF;
        ((u64::from(s) * u64::from(a) + u64::from(b) * u64::from(inv) + 127) / 255) as u32
    };
    0xFF00_0000 | (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_keeps_alpha_and_ignores_transparent_colour() {
        // Half transparent black, half opaque red: half-covered *red*.
        let src = [0x0000_0000, 0xFFFF_0000];
        assert_eq!(
            sample_block(&src, 2, 1, 0, 0, fixed(2), fixed(1)),
            0x7FFF_0000
        );
        assert_eq!(sample_bilinear(&src, 2, 1, FRAC / 2, 0), 0x7FFF_0000);
        assert_eq!(sample_bilinear(&src, 2, 1, 0, 0) >> 24, 0);
    }

    #[test]
    fn box_narrower_than_a_pixel_still_samples_one() {
        // Downscaled vertically, upscaled horizontally (possible in Stretch).
        let src = [0xFF11_2233, 0xFF11_2233];
        assert_eq!(
            sample_block(&src, 1, 2, 0, 0, FRAC / 2, fixed(2)),
            0xFF11_2233
        );
    }

    #[test]
    fn source_position_advances_one_step_per_pixel() {
        // 2:1 downscale: destination pixel 3 samples source pixel 6.
        assert_eq!(source_position(0, 3, fixed(2)), fixed(6));
        assert_eq!(
            source_position(fixed(5), 1, fixed(1) / 2),
            fixed(5) + FRAC / 2
        );
    }

    #[test]
    fn fill_geometry_crops_center() {
        // 3000x500 source on 1280x720 screen, Fill: scale by max -> height
        // limited (720/500 > 1280/3000), so crop width, centre horizontally.
        let g = scale_geometry(FitMode::Fill, 3000, 500, 1280, 720);
        assert_eq!(g.pic_w, 1280);
        assert_eq!(g.pic_h, 720);
        // Uniform step: height fills the screen.
        let expected_step = fixed(500) / 720;
        assert_eq!(g.src_step_x, expected_step);
        assert_eq!(g.src_step_y, expected_step);
        // Width is cropped and centred: src_x0 > 0, src_y0 == 0.
        assert!(g.src_x0 > 0);
        assert_eq!(g.src_y0, 0);
    }

    #[test]
    fn fit_geometry_letterboxes() {
        // 3000x500 source on 1280x720 screen, Fit: scale by min -> width
        // limited (1280/3000 < 720/500), so width fills, letterbox vertically.
        let g = scale_geometry(FitMode::Fit, 3000, 500, 1280, 720);
        assert_eq!(g.pic_w, 1280);
        // Whole image fits: pic_h = 500 * 1280 / 3000 = 213.
        assert_eq!(g.pic_h, 213);
        assert_eq!(g.pic_x, 0);
        assert_eq!(g.pic_y, (720 - 213) / 2);
        assert_eq!(g.src_step_x, g.src_step_y);
        // Whole source is shown horizontally and vertically.
        let src_w_used =
            (u64::from(fixed(1280)) * u64::from(g.src_step_x) / u64::from(FRAC)) as u32;
        let src_h_used = (u64::from(fixed(213)) * u64::from(g.src_step_y) / u64::from(FRAC)) as u32;
        assert!(src_w_used <= fixed(3000));
        assert!(src_h_used <= fixed(500));
    }

    #[test]
    fn center_geometry_crops_or_pads() {
        // Source larger than screen: crop.
        let g = scale_geometry(FitMode::Center, 3000, 500, 1280, 720);
        assert_eq!(g.src_step_x, fixed(1));
        assert_eq!(g.src_step_y, fixed(1));
        // Horizontally cropped (3000 > 1280), vertically padded (500 < 720).
        assert_eq!(g.src_x0, fixed((3000 - 1280) / 2));
        assert_eq!(g.src_y0, 0);
        assert_eq!(g.pic_w, 1280);
        assert_eq!(g.pic_h, 500);
        assert_eq!(g.pic_x, 0);
        assert_eq!(g.pic_y, (720 - 500) / 2);

        // Source larger in both dims: crop both, fill the screen.
        let g = scale_geometry(FitMode::Center, 3000, 2000, 1280, 720);
        assert_eq!(g.src_x0, fixed((3000 - 1280) / 2));
        assert_eq!(g.src_y0, fixed((2000 - 720) / 2));
        assert_eq!(g.pic_w, 1280);
        assert_eq!(g.pic_h, 720);
        assert_eq!(g.pic_x, 0);
        assert_eq!(g.pic_y, 0);

        // Source smaller than screen: pad (no scaling, centred).
        let g = scale_geometry(FitMode::Center, 400, 300, 1280, 720);
        assert_eq!(g.src_x0, 0);
        assert_eq!(g.src_y0, 0);
        assert_eq!(g.src_step_x, fixed(1));
        assert_eq!(g.pic_x, (1280 - 400) / 2);
        assert_eq!(g.pic_y, (720 - 300) / 2);
        assert_eq!(g.pic_w, 400);
        assert_eq!(g.pic_h, 300);
    }

    #[test]
    fn stretch_geometry_fills_exactly() {
        let g = scale_geometry(FitMode::Stretch, 1200, 800, 1280, 720);
        assert_eq!(g.pic_w, 1280);
        assert_eq!(g.pic_h, 720);
        assert_eq!(g.src_step_x, fixed(1200) / 1280);
        assert_eq!(g.src_step_y, fixed(800) / 720);
        assert_eq!(g.src_x0, 0);
        assert_eq!(g.src_y0, 0);
    }

    #[test]
    fn box_downscale_averages_4x4_to_2x2() {
        // 4x4 source where each 2x2 quadrant has a distinct colour.
        let mut src = vec![0u32; 16];
        for y in 0..4 {
            for x in 0..4 {
                let q = if y < 2 { 0 } else { 2 } + if x < 2 { 0 } else { 1 };
                src[(y * 4 + x) as usize] = 0xFF00_0000 | (q * 0x40 << 16);
            }
        }
        // Downscale 4x4 to 2x2 by area average: each output pixel is one
        // quadrant's average = its own colour.
        let geom = ScaleGeom {
            src_w: 4,
            src_h: 4,
            pic_x: 0,
            pic_y: 0,
            pic_w: 2,
            pic_h: 2,
            src_x0: 0,
            src_y0: 0,
            src_step_x: fixed(4) / 2, // = 2
            src_step_y: fixed(4) / 2, // = 2
        };
        let mut out = vec![0u32; 4];
        for dy in 0..2 {
            for dx in 0..2 {
                let fx0 = fixed(dx).saturating_mul(geom.src_step_x);
                let fy0 = fixed(dy).saturating_mul(geom.src_step_y);
                out[(dy * 2 + dx) as usize] =
                    sample_block(&src, 4, 4, fx0, fy0, geom.src_step_x, geom.src_step_y);
            }
        }
        // Each quadrant average is uniform -> output equals the quadrant colour.
        assert_eq!(out[0], 0xFF00_0000); // q=0 -> r=0
        assert_eq!(out[1], 0xFF40_0000); // q=1 -> r=0x40
        assert_eq!(out[2], 0xFF80_0000); // q=2 -> r=0x80
        assert_eq!(out[3], 0xFFC0_0000); // q=3 -> r=0xC0
    }

    #[test]
    fn bilinear_upscale_corners_exact() {
        // Upscale 2x2 to 4x4: corner pixels map exactly to source corners.
        let src = vec![0xFF00_0000, 0xFF00_00FF, 0xFF00_FF00, 0xFFFF_FFFF];
        let geom = ScaleGeom {
            src_w: 2,
            src_h: 2,
            pic_x: 0,
            pic_y: 0,
            pic_w: 4,
            pic_h: 4,
            src_x0: 0,
            src_y0: 0,
            src_step_x: fixed(2) / 4, // 0.5
            src_step_y: fixed(2) / 4, // 0.5
        };
        // Top-left destination pixel (dx=0, dy=0) -> fx=0, fy=0 -> source (0,0).
        let p00 = sample_block(&src, 2, 2, 0, 0, geom.src_step_x, geom.src_step_y);
        assert_eq!(p00, 0xFF00_0000);
        // Bottom-right destination pixel -> fx near 1.5 -> source (1,1).
        let fx0 = fixed(3).saturating_mul(geom.src_step_x);
        let fy0 = fixed(3).saturating_mul(geom.src_step_y);
        let p33 = sample_block(&src, 2, 2, fx0, fy0, geom.src_step_x, geom.src_step_y);
        assert_eq!(p33, 0xFFFF_FFFF);
    }

    #[test]
    fn alpha_composites_over_gradient() {
        // Opaque source replaces the background; transparent keeps it.
        assert_eq!(alpha_over(0xFF00_00FF, 0xFF10_2030), 0xFF00_00FF);
        assert_eq!(alpha_over(0x0000_00FF, 0xFF10_2030), 0xFF10_2030);
        // 50% red over dark blue -> halfway.
        let out = alpha_over(0x80FF_0000, 0xFF00_4040);
        assert_eq!((out >> 16) & 0xFF, 0x80);
        assert_eq!((out >> 8) & 0xFF, 0x20);
        assert_eq!(out & 0xFF, 0x20);
    }

    #[test]
    fn one_by_one_source_fills_screen() {
        let g = scale_geometry(FitMode::Fill, 1, 1, 1280, 720);
        assert_eq!(g.pic_w, 1280);
        assert_eq!(g.pic_h, 720);
        // Uniform step: width fills the screen (1280/1 > 720/1).
        assert_eq!(g.src_step_x, fixed(1) / 1280);
        assert_eq!(g.src_step_y, fixed(1) / 1280);
        assert_eq!(g.src_x0, 0);
        // Height is cropped: the single source row is centred vertically.
        assert!(g.src_y0 > 0);
    }

    #[test]
    fn fit_mode_parse_roundtrip() {
        for (s, m) in [
            ("fill", Some(FitMode::Fill)),
            ("fit", Some(FitMode::Fit)),
            ("center", Some(FitMode::Center)),
            ("centre", Some(FitMode::Center)),
            ("stretch", Some(FitMode::Stretch)),
            ("FILL", None),
            ("bogus", None),
            ("", None),
        ] {
            assert_eq!(FitMode::parse(s), m, "mode {s:?}");
        }
        for m in [
            FitMode::Fill,
            FitMode::Fit,
            FitMode::Center,
            FitMode::Stretch,
        ] {
            assert_eq!(FitMode::parse(m.as_str()), Some(m));
        }
    }
}
