//! SIMD-accelerated pixel row operations with exact scalar twins.
//!
//! Provides opaque copy, premultiplied alpha-over blend, and black shadow
//! coverage blend. On AArch64, NEON processes 4 pixels per iteration and falls
//! back to the scalar loop for any trailing pixels.

const FULL_ALPHA: u32 = 255;

/// Copy `src` pixels into `dst` (opaque fast path).
#[inline]
pub fn copy_opaque(dst: &mut [u32], src: &[u32]) {
    let n = dst.len().min(src.len());
    #[cfg(target_arch = "aarch64")]
    {
        copy_opaque_neon(&mut dst[..n], &src[..n]);
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        copy_opaque_scalar(&mut dst[..n], &src[..n]);
    }
}

/// Scalar opaque copy.
#[inline]
pub fn copy_opaque_scalar(dst: &mut [u32], src: &[u32]) {
    let n = dst.len().min(src.len());
    dst[..n].copy_from_slice(&src[..n]);
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn copy_opaque_neon(dst: &mut [u32], src: &[u32]) {
    use core::arch::aarch64::{vld1q_u32, vst1q_u32};
    let n = dst.len().min(src.len());
    let mut i = 0;
    while i + 4 <= n {
        // SAFETY: i + 4 <= n guarantees both slices have 4 valid u32 elements.
        unsafe {
            let v = vld1q_u32(src.as_ptr().add(i));
            vst1q_u32(dst.as_mut_ptr().add(i), v);
        }
        i += 4;
    }
    if i < n {
        dst[i..n].copy_from_slice(&src[i..n]);
    }
}

/// Premultiplied alpha-over blend of one pixel (`src` over `dst`).
#[inline]
pub fn over_premul_scalar(dst: u32, src: u32) -> u32 {
    let alpha = src >> 24;
    if alpha == 0 {
        return dst;
    }
    if alpha == FULL_ALPHA {
        return src;
    }
    let inv = FULL_ALPHA - alpha;
    let mix = |shift: u32| {
        let s = (src >> shift) & 0xFF;
        let d = (dst >> shift) & 0xFF;
        (s + (d * inv + 127) / FULL_ALPHA).min(FULL_ALPHA) << shift
    };
    mix(24) | mix(16) | mix(8) | mix(0)
}

/// Blend a row of premultiplied `src` pixels over `dst`.
#[inline]
pub fn blend_premul_row(dst: &mut [u32], src: &[u32]) {
    let n = dst.len().min(src.len());
    #[cfg(target_arch = "aarch64")]
    {
        blend_premul_row_neon(&mut dst[..n], &src[..n]);
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        blend_premul_row_scalar(&mut dst[..n], &src[..n]);
    }
}

/// Scalar premultiplied alpha-over row blend.
#[inline]
pub fn blend_premul_row_scalar(dst: &mut [u32], src: &[u32]) {
    for (d, &s) in dst.iter_mut().zip(src.iter()) {
        *d = over_premul_scalar(*d, s);
    }
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn neon_div255_u32(val: core::arch::aarch64::uint32x4_t) -> core::arch::aarch64::uint32x4_t {
    use core::arch::aarch64::{vaddq_u32, vdupq_n_u32, vshrq_n_u32};
    let t = vaddq_u32(val, vdupq_n_u32(127));
    vshrq_n_u32::<8>(vaddq_u32(vaddq_u32(t, vdupq_n_u32(1)), vshrq_n_u32::<8>(t)))
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn blend_premul_lane_neon(
    sc: core::arch::aarch64::uint32x4_t,
    dc: core::arch::aarch64::uint32x4_t,
    inv: core::arch::aarch64::uint32x4_t,
    mask: core::arch::aarch64::uint32x4_t,
) -> core::arch::aarch64::uint32x4_t {
    use core::arch::aarch64::{vaddq_u32, vminq_u32, vmulq_u32};
    vminq_u32(vaddq_u32(sc, neon_div255_u32(vmulq_u32(dc, inv))), mask)
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn blend_premul_4_neon(
    src: core::arch::aarch64::uint32x4_t,
    dst: core::arch::aarch64::uint32x4_t,
    c255: core::arch::aarch64::uint32x4_t,
) -> core::arch::aarch64::uint32x4_t {
    use core::arch::aarch64::{vandq_u32, vorrq_u32, vshlq_n_u32, vshrq_n_u32, vsubq_u32};
    let inv = vsubq_u32(c255, vshrq_n_u32::<24>(src));
    let ca = vshlq_n_u32::<24>(blend_premul_lane_neon(
        vandq_u32(vshrq_n_u32::<24>(src), c255),
        vandq_u32(vshrq_n_u32::<24>(dst), c255),
        inv,
        c255,
    ));
    let cr = vshlq_n_u32::<16>(blend_premul_lane_neon(
        vandq_u32(vshrq_n_u32::<16>(src), c255),
        vandq_u32(vshrq_n_u32::<16>(dst), c255),
        inv,
        c255,
    ));
    let cg = vshlq_n_u32::<8>(blend_premul_lane_neon(
        vandq_u32(vshrq_n_u32::<8>(src), c255),
        vandq_u32(vshrq_n_u32::<8>(dst), c255),
        inv,
        c255,
    ));
    let cb = blend_premul_lane_neon(vandq_u32(src, c255), vandq_u32(dst, c255), inv, c255);
    vorrq_u32(vorrq_u32(ca, cr), vorrq_u32(cg, cb))
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn blend_premul_row_neon(dst: &mut [u32], src: &[u32]) {
    use core::arch::aarch64::{vdupq_n_u32, vld1q_u32, vst1q_u32};
    let n = dst.len().min(src.len());
    let mut i = 0;
    // SAFETY: aarch64 baseline guarantees NEON.
    let c255 = unsafe { vdupq_n_u32(FULL_ALPHA) };
    while i + 4 <= n {
        let s_all_zero = src[i] | src[i + 1] | src[i + 2] | src[i + 3];
        if s_all_zero == 0 {
            i += 4;
            continue;
        }
        // SAFETY: i + 4 <= n guarantees 4 valid u32 elements in src and dst.
        unsafe {
            let s = vld1q_u32(src.as_ptr().add(i));
            let a_all = (src[i] & src[i + 1] & src[i + 2] & src[i + 3]) >> 24;
            if a_all == FULL_ALPHA {
                vst1q_u32(dst.as_mut_ptr().add(i), s);
            } else {
                let d = vld1q_u32(dst.as_ptr().add(i));
                vst1q_u32(dst.as_mut_ptr().add(i), blend_premul_4_neon(s, d, c255));
            }
        }
        i += 4;
    }
    blend_premul_row_scalar(&mut dst[i..n], &src[i..n]);
}

/// Blend a row of black shadow coverage (`0..=255`) scaled by `strength` (`0..=255`)
/// over `dst`. Keeps destination alpha opaque (`0xFF`).
#[inline]
pub fn blend_shadow_row(dst: &mut [u32], coverage: &[u8], strength: u32) {
    let n = dst.len().min(coverage.len());
    if strength == 0 || n == 0 {
        return;
    }
    #[cfg(target_arch = "aarch64")]
    {
        blend_shadow_row_neon(&mut dst[..n], &coverage[..n], strength);
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        blend_shadow_row_scalar(&mut dst[..n], &coverage[..n], strength);
    }
}

/// Scalar black shadow coverage row blend.
#[inline]
pub fn blend_shadow_row_scalar(dst: &mut [u32], coverage: &[u8], strength: u32) {
    for (d, &c) in dst.iter_mut().zip(coverage.iter()) {
        let a = (u32::from(c) * strength + 127) / FULL_ALPHA;
        if a == 0 {
            continue;
        }
        let inv = FULL_ALPHA - a;
        let r = (((*d >> 16) & 0xFF) * inv + 127) / FULL_ALPHA;
        let g = (((*d >> 8) & 0xFF) * inv + 127) / FULL_ALPHA;
        let b = ((*d & 0xFF) * inv + 127) / FULL_ALPHA;
        *d = 0xFF00_0000 | (r << 16) | (g << 8) | b;
    }
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn blend_shadow_row_neon(dst: &mut [u32], coverage: &[u8], strength: u32) {
    use core::arch::aarch64::{
        vandq_u32, vdupq_n_u32, vld1q_u32, vmulq_u32, vorrq_u32, vshlq_n_u32, vshrq_n_u32,
        vst1q_u32, vsubq_u32,
    };
    let n = dst.len().min(coverage.len());
    let mut i = 0;
    // SAFETY: aarch64 baseline guarantees NEON.
    let (mask_ff, c255, alpha_mask, v_strength) = unsafe {
        (
            vdupq_n_u32(0xFF),
            vdupq_n_u32(FULL_ALPHA),
            vdupq_n_u32(0xFF00_0000),
            vdupq_n_u32(strength),
        )
    };
    while i + 4 <= n {
        let c_any = coverage[i] | coverage[i + 1] | coverage[i + 2] | coverage[i + 3];
        if c_any == 0 {
            i += 4;
            continue;
        }
        let cov_arr = [
            u32::from(coverage[i]),
            u32::from(coverage[i + 1]),
            u32::from(coverage[i + 2]),
            u32::from(coverage[i + 3]),
        ];
        // SAFETY: i + 4 <= n keeps loads and stores in bounds.
        unsafe {
            let cov = vld1q_u32(cov_arr.as_ptr());
            let a = neon_div255_u32(vmulq_u32(cov, v_strength));
            let inv = vsubq_u32(c255, a);
            let d = vld1q_u32(dst.as_ptr().add(i));
            let r = neon_div255_u32(vmulq_u32(vandq_u32(vshrq_n_u32::<16>(d), mask_ff), inv));
            let g = neon_div255_u32(vmulq_u32(vandq_u32(vshrq_n_u32::<8>(d), mask_ff), inv));
            let b = neon_div255_u32(vmulq_u32(vandq_u32(d, mask_ff), inv));
            let out = vorrq_u32(
                alpha_mask,
                vorrq_u32(vshlq_n_u32::<16>(r), vorrq_u32(vshlq_n_u32::<8>(g), b)),
            );
            vst1q_u32(dst.as_mut_ptr().add(i), out);
        }
        i += 4;
    }
    blend_shadow_row_scalar(&mut dst[i..n], &coverage[i..n], strength);
}

/// Convert a row of Wayland `WL_SHM_FORMAT_ARGB8888` (`0xAARRGGBB`) pixels
/// into framebuffer-native `0xAABBGGRR` order.
#[inline]
pub fn copy_argb8888_to_fb_row(dst: &mut [u32], src: &[u32]) {
    let n = dst.len().min(src.len());
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: `aarch64` baseline guarantees NEON; slices are bounded by `n`.
        unsafe { copy_argb8888_to_fb_row_neon(&mut dst[..n], &src[..n]) };
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        copy_argb8888_to_fb_row_scalar(&mut dst[..n], &src[..n]);
    }
}

/// Scalar reference twin for [`copy_argb8888_to_fb_row`].
#[inline]
pub fn copy_argb8888_to_fb_row_scalar(dst: &mut [u32], src: &[u32]) {
    for (d, &s) in dst.iter_mut().zip(src.iter()) {
        *d = crate::display::graphics::swap_rb(s);
    }
}

#[cfg(target_arch = "aarch64")]
// SAFETY: caller ensures `dst.len() == src.len()`.
unsafe fn copy_argb8888_to_fb_row_neon(dst: &mut [u32], src: &[u32]) {
    use core::arch::aarch64::{
        vandq_u32, vdupq_n_u32, vld1q_u32, vorrq_u32, vshlq_n_u32, vshrq_n_u32, vst1q_u32,
    };
    let n = dst.len().min(src.len());
    let mut i = 0;
    let mask_ag = vdupq_n_u32(0xFF00_FF00);
    let mask_r = vdupq_n_u32(0x00FF_0000);
    let mask_b = vdupq_n_u32(0x0000_00FF);
    while i + 4 <= n {
        // SAFETY: `i + 4 <= n` keeps both loads and stores in bounds.
        let v = vld1q_u32(src.as_ptr().add(i));
        let ag = vandq_u32(v, mask_ag);
        let r_to_b = vshrq_n_u32::<16>(vandq_u32(v, mask_r));
        let b_to_r = vshlq_n_u32::<16>(vandq_u32(v, mask_b));
        vst1q_u32(
            dst.as_mut_ptr().add(i),
            vorrq_u32(ag, vorrq_u32(r_to_b, b_to_r)),
        );
        i += 4;
    }
    copy_argb8888_to_fb_row_scalar(&mut dst[i..n], &src[i..n]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const WIDTHS: &[usize] = &[0, 1, 3, 4, 7, 8, 15, 16, 17, 1920];

    #[test]
    fn copy_opaque_matches_scalar_all_widths() {
        for &w in WIDTHS {
            let src: alloc::vec::Vec<u32> = (0..w)
                .map(|i| 0xFF00_0000 | (i as u32).wrapping_mul(2654435761))
                .collect();
            let mut a = vec![0xDEAD_BEEFu32; w];
            let mut b = a.clone();
            copy_opaque(&mut a, &src);
            copy_opaque_scalar(&mut b, &src);
            assert_eq!(a, b, "width {w}");
        }
    }

    #[test]
    fn argb8888_to_fb_matches_scalar_all_widths() {
        for &w in WIDTHS {
            let src: alloc::vec::Vec<u32> = (0..w)
                .map(|i| 0x8000_0000 | (i as u32).wrapping_mul(0x0102_0305))
                .collect();
            let mut a = vec![0u32; w];
            let mut b = vec![0u32; w];
            copy_argb8888_to_fb_row(&mut a, &src);
            copy_argb8888_to_fb_row_scalar(&mut b, &src);
            assert_eq!(a, b, "width {w}");
            for (&orig, &conv) in src.iter().zip(a.iter()) {
                assert_eq!(conv, crate::display::graphics::swap_rb(orig));
            }
        }
    }

    #[test]
    fn blend_premul_matches_scalar_all_widths() {
        for &w in WIDTHS {
            let src: alloc::vec::Vec<u32> = (0..w)
                .map(|i| match i % 4 {
                    0 => 0x0000_0000,
                    1 => 0xFF11_2233,
                    2 => 0x8040_2010,
                    _ => 0x4010_2030,
                })
                .collect();
            let mut a: alloc::vec::Vec<u32> = (0..w).map(|i| 0xFFAA_BBCC ^ (i as u32)).collect();
            let mut b = a.clone();
            blend_premul_row(&mut a, &src);
            blend_premul_row_scalar(&mut b, &src);
            assert_eq!(a, b, "width {w}");
        }
    }

    #[test]
    fn blend_premul_matches_scalar_edge_alphas() {
        let alphas: &[u32] = &[0, 1, 127, 128, 254, 255];
        for &w in WIDTHS {
            let src: alloc::vec::Vec<u32> = (0..w)
                .map(|i| {
                    let a = alphas[i % alphas.len()];
                    let c = (a / 2).min(a);
                    (a << 24) | (c << 16) | ((c / 2) << 8) | a
                })
                .collect();
            let mut a: alloc::vec::Vec<u32> =
                (0..w).map(|i| 0xFF80_C040 ^ (i as u32 * 0x0101)).collect();
            let mut b = a.clone();
            blend_premul_row(&mut a, &src);
            blend_premul_row_scalar(&mut b, &src);
            assert_eq!(a, b, "edge alpha width {w}");
        }
    }

    #[test]
    fn blend_shadow_matches_scalar_all_widths() {
        for &w in WIDTHS {
            let cov: alloc::vec::Vec<u8> = (0..w).map(|i| ((i * 37) % 256) as u8).collect();
            let mut a: alloc::vec::Vec<u32> = (0..w).map(|i| 0xFF80_90A0 ^ (i as u32)).collect();
            let mut b = a.clone();
            blend_shadow_row(&mut a, &cov, 180);
            blend_shadow_row_scalar(&mut b, &cov, 180);
            assert_eq!(a, b, "width {w}");
        }
    }
}
