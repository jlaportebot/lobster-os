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
fn blend_premul_row_neon(dst: &mut [u32], src: &[u32]) {
    use core::arch::aarch64::{vld1q_u32, vst1q_u32};
    let n = dst.len().min(src.len());
    let mut i = 0;
    while i + 4 <= n {
        let s_all_zero = src[i] | src[i + 1] | src[i + 2] | src[i + 3];
        if s_all_zero == 0 {
            i += 4;
            continue;
        }
        // Check if all 4 pixels are fully opaque
        let a0 = src[i] >> 24;
        let a1 = src[i + 1] >> 24;
        let a2 = src[i + 2] >> 24;
        let a3 = src[i + 3] >> 24;
        if a0 == FULL_ALPHA && a1 == FULL_ALPHA && a2 == FULL_ALPHA && a3 == FULL_ALPHA {
            // SAFETY: i + 4 <= n guarantees 4 valid u32 elements in src and dst.
            unsafe {
                let s = vld1q_u32(src.as_ptr().add(i));
                vst1q_u32(dst.as_mut_ptr().add(i), s);
            }
            i += 4;
            continue;
        }
        // Mixed alpha: use scalar exact division per pixel for bit-exact parity.
        for j in i..i + 4 {
            dst[j] = over_premul_scalar(dst[j], src[j]);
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
    let n = dst.len().min(coverage.len());
    let mut i = 0;
    while i + 4 <= n {
        let c_any = coverage[i] | coverage[i + 1] | coverage[i + 2] | coverage[i + 3];
        if c_any == 0 {
            i += 4;
            continue;
        }
        blend_shadow_row_scalar(&mut dst[i..i + 4], &coverage[i..i + 4], strength);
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
