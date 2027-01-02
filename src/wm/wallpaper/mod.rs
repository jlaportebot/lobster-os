//! Picture wallpapers for LobsterOS (roadmap O2.7).
//!
//! Supports Fill / Fit / Center / Stretch scaling of PNG and JPEG pictures,
//! cached as one opaque framebuffer-sized frame, persisted across reboots.
//!
//! The module is split into three files:
//! * [`gradient`] — one integer gradient row function used by every paint path
//! * [`scale`] — pure, host-tested scaling maths
//! * this file — state, public API, paint paths, persistence, shell command

use crate::apps::settings::store;
use crate::arch::ArchTimer;
use crate::display::fb::device_info;
use crate::display::graphics;
use crate::display::image;
use crate::vfs::api as vfs;
use crate::wm::scene::damage_all;
use crate::wm::wallpaper::gradient::row_color as gradient_row_color;
pub use crate::wm::wallpaper::scale::FitMode;
use crate::wm::wallpaper::scale::{
    alpha_over, sample_bilinear, sample_block, scale_geometry, source_position, ScaleGeom, FRAC,
};

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write as FmtWrite;

mod gradient;
mod scale;

/// Gradient presets (top and bottom colours, `0xAARRGGBB`).
#[derive(Clone, Copy)]
pub struct Preset {
    pub name: &'static str,
    pub top: u32,
    pub bottom: u32,
}

/// Built-in wallpaper presets (Nord + friends)
pub static PRESETS: &[Preset] = &[
    Preset {
        name: "Nord Dusk",
        top: 0xFF2E3440,
        bottom: 0xFF3B4252,
    },
    Preset {
        name: "Nord Aurora",
        top: 0xFF5E81AC,
        bottom: 0xFF2E3440,
    },
    Preset {
        name: "Deep Ocean",
        top: 0xFF0F2027,
        bottom: 0xFF203A43,
    },
    Preset {
        name: "Sunset",
        top: 0xFF355C7D,
        bottom: 0xFFC06C84,
    },
    Preset {
        name: "Forest",
        top: 0xFF134E5E,
        bottom: 0xFF71B280,
    },
    Preset {
        name: "Royal",
        top: 0xFF141E30,
        bottom: 0xFF243B55,
    },
    Preset {
        name: "Midnight",
        top: 0xFF0B1021,
        bottom: 0xFF1B2735,
    },
];

static mut ACTIVE: usize = 0;

/// Active picture (deferred at boot, decoded on demand).
struct Picture {
    path: String,
    mode: FitMode,
}

/// The active picture, if any. `None` means a gradient preset is shown.
static mut PICTURE: Option<Picture> = None;

/// Scaled, opaque, framebuffer-sized picture cache (stored `0xAABBGGRR`
/// format). `None` when no picture is active or the cache is stale.
static mut CACHE: Option<Vec<u32>> = None;
/// Framebuffer size the cache was built for.
static mut CACHE_W: u32 = 0;
static mut CACHE_H: u32 = 0;

/// Decode + scale timings (milliseconds), populated by the last
/// [`set_picture`] / [`set_mode`] / [`load_deferred`] call.
static mut DECODE_MS: u64 = 0;
static mut SCALE_MS: u64 = 0;

/// Largest source file we will decode, in bytes.
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Largest source image dimension, in pixels.
const MAX_DIM: u32 = 4096;

/// Get the active preset index
pub fn active_index() -> usize {
    unsafe { ACTIVE }
}

/// Get the active preset
pub fn active() -> &'static Preset {
    &PRESETS[active_index() % PRESETS.len()]
}

/// Cycle to the next preset and persist the choice.
pub fn next() {
    unsafe {
        ACTIVE = (ACTIVE + 1) % PRESETS.len();
        PICTURE = None;
        CACHE = None;
    }
    persist();
    damage_all();
    crate::wm::notifications::info("Wallpaper", active().name);
}

/// Set a preset by index (clamped) and persist.
pub fn set_index(i: usize) {
    unsafe {
        ACTIVE = i % PRESETS.len();
        PICTURE = None;
        CACHE = None;
    }
    persist();
    damage_all();
}

/// Set a preset by name (case-insensitive). Returns true when found.
pub fn set_by_name(name: &str) -> bool {
    for (i, p) in PRESETS.iter().enumerate() {
        if p.name.eq_ignore_ascii_case(name) {
            set_index(i);
            return true;
        }
    }
    false
}

fn persist() {
    store::save();
}

/// Wallpaper errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperError {
    /// The picture file could not be read.
    Read,
    /// The picture data could not be decoded.
    Decode(image::ImageError),
    /// The source is too large (over 4096x4096 or over 16 MiB).
    TooLarge,
    /// No framebuffer is available.
    NoDisplay,
}

impl core::fmt::Display for WallpaperError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            WallpaperError::Read => write!(f, "read failed"),
            WallpaperError::Decode(e) => write!(f, "decode failed: {e:?}"),
            WallpaperError::TooLarge => write!(f, "source too large"),
            WallpaperError::NoDisplay => write!(f, "no display"),
        }
    }
}

/// Read and decode a picture within the size limits.
fn decode_picture(path: &str) -> Result<image::Image, WallpaperError> {
    let data = vfs::read_file(path).map_err(|_| WallpaperError::Read)?;
    if data.len() as u64 > MAX_FILE_BYTES {
        return Err(WallpaperError::TooLarge);
    }
    let decoded = image::decode(&data).map_err(WallpaperError::Decode)?;
    if decoded.width > MAX_DIM || decoded.height > MAX_DIM {
        return Err(WallpaperError::TooLarge);
    }
    Ok(decoded)
}

/// Set the wallpaper to a picture file in `mode`, scaling it to the
/// framebuffer size, caching it, persisting the choice and forcing a full
/// redraw.
///
/// # Errors
/// [`WallpaperError::Read`] when the file cannot be read,
/// [`WallpaperError::TooLarge`] when it exceeds 16 MiB or 4096×4096,
/// [`WallpaperError::Decode`] when it is not a decodable PNG/JPEG, and
/// [`WallpaperError::NoDisplay`] when there is no framebuffer.
pub fn set_picture(path: &str, mode: FitMode) -> Result<(), WallpaperError> {
    let start = ArchTimer::uptime_ms();
    let decoded = decode_picture(path)?;
    let fb = device_info();
    if fb.width == 0 || fb.height == 0 || fb.virt_addr == 0 {
        return Err(WallpaperError::NoDisplay);
    }

    let decode_ms = ArchTimer::uptime_ms().saturating_sub(start);
    let scale_start = ArchTimer::uptime_ms();
    build_cache(&decoded, mode, fb.width, fb.height);
    let scale_ms = ArchTimer::uptime_ms().saturating_sub(scale_start);

    unsafe {
        PICTURE = Some(Picture {
            path: path.to_string(),
            mode,
        });
        DECODE_MS = decode_ms;
        SCALE_MS = scale_ms;
    }

    persist();
    // Do NOT paint directly to FRONT_BUF — render_apps() in tick_scene()
    // writes to FRONT_BUF and would overwrite the wallpaper. Instead, mark
    // the full screen damaged so scene::compose() → paint_into() re-paints
    // the wallpaper from cache into scene.back, then present() copies it to
    // the device framebuffer.
    damage_all();
    Ok(())
}

/// Apply a saved wallpaper preference at boot: record a picture + mode
/// without decoding (decode happens later in [`load_deferred`]), or switch
/// back to a gradient preset.
pub fn set_theme_wallpaper(wallpaper: &str, wallpaper_mode: &str) {
    if let Some(path) = wallpaper.strip_prefix("image:") {
        let mode = FitMode::parse(wallpaper_mode).unwrap_or(FitMode::Fill);
        restore_deferred(path, mode);
    } else {
        set_by_name(wallpaper);
    }
}

/// Return the setting value for `wallpaper`: `image:<path>` when a picture
/// is active, else the active gradient preset name.
pub fn persistence_name() -> String {
    unsafe {
        PICTURE
            .as_ref()
            .map(|p| format!("image:{}", p.path))
            .unwrap_or_else(|| active().name.to_string())
    }
}

/// Return the setting value for `wallpaper_mode`: the active fit mode, or
/// `fill` when a gradient is shown.
pub fn persistence_mode() -> &'static str {
    unsafe { PICTURE.as_ref().map(|p| p.mode.as_str()).unwrap_or("fill") }
}

/// Record a picture + mode without decoding it; [`load_deferred`] decodes.
pub fn restore_deferred(path: &str, mode: FitMode) {
    unsafe {
        PICTURE = Some(Picture {
            path: path.to_string(),
            mode,
        });
        CACHE = None;
    }
}

/// Decode and scale the picture recorded by [`restore_deferred`], then force
/// a full redraw. Called once right after `desktop-ready` is printed.
pub fn load_deferred() {
    let (path, mode) = unsafe {
        PICTURE
            .as_ref()
            .map(|p| (p.path.clone(), p.mode))
            .unwrap_or((String::new(), FitMode::Fill))
    };
    if path.is_empty() {
        return;
    }
    let _ = set_picture(&path, mode);
}

/// Re-decode the current picture (if any) in a new scaling mode.
///
/// # Errors
/// [`WallpaperError::Read`] / [`WallpaperError::Decode`] /
/// [`WallpaperError::TooLarge`] / [`WallpaperError::NoDisplay`] as for
/// [`set_picture`].
pub fn set_mode(mode: FitMode) -> Result<(), WallpaperError> {
    let path = unsafe { PICTURE.as_ref().map(|p| p.path.clone()) };
    let Some(path) = path else {
        return Ok(());
    };
    set_picture(&path, mode)
}

/// Re-scale the current picture for a new framebuffer size (called from
/// [`crate::wm::display_change::apply_mode`] where display changes paint).
pub fn on_resolution_change() {
    let (path, mode) = unsafe {
        PICTURE
            .as_ref()
            .map(|p| (p.path.clone(), p.mode))
            .unwrap_or((String::new(), FitMode::Fill))
    };
    if path.is_empty() {
        return;
    }
    let _ = set_picture(&path, mode);
}

/// Build the opaque framebuffer-sized cache from a decoded image in `mode`.
fn build_cache(decoded: &image::Image, mode: FitMode, fb_w: u32, fb_h: u32) {
    let preset = active();
    let geom = scale_geometry(mode, decoded.width, decoded.height, fb_w, fb_h);

    let row_pixels = fb_w as usize;
    let mut cache = vec![0u32; row_pixels * fb_h as usize];

    let src = &decoded.pixels;
    let src_w = decoded.width;
    let src_h = decoded.height;

    for y in 0..fb_h {
        let base = (y as usize) * row_pixels;
        let row = &mut cache[base..base + row_pixels];
        let bg = graphics::fx(gradient_row_color(preset, y, fb_h));
        for px in row.iter_mut() {
            *px = bg;
        }
        paint_cache_row(row, &geom, src, src_w, src_h, y, fb_h, preset);
    }

    unsafe {
        CACHE = Some(cache);
        CACHE_W = fb_w;
        CACHE_H = fb_h;
    }
}

/// Paint one source-sampled row segment into `row` (which already holds the
/// gradient background) for destination row `y`.
#[allow(clippy::too_many_arguments)]
fn paint_cache_row(
    row: &mut [u32],
    geom: &ScaleGeom,
    src: &[u32],
    src_w: u32,
    src_h: u32,
    y: u32,
    fb_h: u32,
    preset: &Preset,
) {
    if y < geom.pic_y || y >= geom.pic_y.saturating_add(geom.pic_h) {
        return;
    }
    let dy = y - geom.pic_y;
    let fy = source_position(geom.src_y0, dy, geom.src_step_y);
    for x in geom.pic_x..geom.pic_x.saturating_add(geom.pic_w) {
        let dx = x - geom.pic_x;
        let fx = source_position(geom.src_x0, dx, geom.src_step_x);
        let bg = gradient_row_color(preset, y, fb_h);
        let src_px = if fx >> 16 < src_w && (fy >> 16) < src_h {
            sample(src, src_w, src_h, fx, fy, geom.src_step_x, geom.src_step_y)
        } else {
            0xFF00_0000
        };
        row[x as usize] = graphics::fx(alpha_over(src_px, bg));
    }
}

/// Sample one source pixel: area-average (box) when downscaling, bilinear
/// when upscaling.
fn sample(src: &[u32], src_w: u32, src_h: u32, fx: u32, fy: u32, step_x: u32, step_y: u32) -> u32 {
    let downscaling = step_x >= FRAC || step_y >= FRAC;
    if downscaling {
        sample_block(src, src_w, src_h, fx, fy, step_x, step_y)
    } else {
        sample_bilinear(src, src_w, src_h, fx, fy)
    }
}

/// Read wallpaper pixels of row `y`, starting at column `x0`, into `dst`: the
/// cached picture when one is active and matches the framebuffer size, else
/// the gradient.
pub fn stored_row(x0: u32, y: u32, dst: &mut [u32]) {
    let fb = device_info();
    let limit = dst.len().min(fb.width.saturating_sub(x0) as usize);
    if limit == 0 {
        return;
    }
    let dst = &mut dst[..limit];
    // SAFETY: the cache is only written by the main loop, which is also the
    // only painter, so no mutable alias exists while it is read.
    unsafe {
        if let Some(cache) = CACHE.as_ref() {
            if CACHE_W == fb.width && CACHE_H == fb.height && y < CACHE_H {
                copy_cached_row(cache, CACHE_W, x0, y, dst);
                return;
            }
        }
    }
    dst.fill(graphics::fx(gradient_row_color(active(), y, fb.height)));
}

/// Copy `dst.len()` pixels of row `y`, from column `x0`, out of a picture that
/// is `width` pixels wide.
fn copy_cached_row(cache: &[u32], width: u32, x0: u32, y: u32, dst: &mut [u32]) {
    let start = y as usize * width as usize + x0 as usize;
    dst.copy_from_slice(&cache[start..start + dst.len()]);
}

/// Paint the wallpaper into the back buffer (row-fill, QEMU-optimised).
///
/// # Safety
/// `back_buf` must point to a writable buffer of at least
/// `fb.width * fb.height` pixels for the duration of the call.
pub unsafe fn paint(fb: &crate::display::fb::FramebufferInfo, back_buf: *mut u32) {
    let width = fb.width as usize;
    for y in 0..fb.height as usize {
        // SAFETY: the caller guarantees `width * height` writable pixels.
        let row = core::slice::from_raw_parts_mut(back_buf.add(y * width), width);
        stored_row(0, y as u32, row);
    }
}

/// Paint the wallpaper DIRECTLY to the device framebuffer (QEMU path).
/// Uses [`device_info`] rather than [`get_info`] so that, when a window has
/// installed itself as the render target, we still write to the screen
/// and not to the window's off-screen buffer.
///
/// Writes straight to FRONT_BUF (== `fb.virt_addr`), bypassing the scene
/// back buffer. Do NOT mark the screen dirty here — on QEMU the scene
/// composer (`tick_scene` → `scene::compose`) would copy the stale scene
/// back buffer over the freshly painted pixels.
pub fn paint_to_screen() {
    let fb = device_info();
    if fb.width == 0 || fb.virt_addr == 0 {
        return;
    }
    // SAFETY: `fb.virt_addr` points to the device framebuffer, `fb.height` rows of
    // `fb.width` pixels each.
    unsafe {
        paint(&fb, fb.virt_addr as *mut u32);
    }
}

/// Paint a single wallpaper row into a destination slice (for dirty-rect
/// repair).
pub fn paint_row(_fb: &crate::display::fb::FramebufferInfo, x0: u32, y: u32, dst: &mut [u32]) {
    stored_row(x0, y, dst);
}

/// Repaint an exposed screen region with the wallpaper (window destroyed,
// nothing else repaints the desktop on the QEMU direct-FB path).
///
/// Uses `blit_stored` per row instead of per-pixel `draw_pixel`.
pub fn erase_region(x: u32, y: u32, w: u32, h: u32) {
    let fb = device_info();
    if fb.width == 0 || fb.height == 0 {
        return;
    }
    let x1 = x.min(fb.width);
    let y1 = y.min(fb.height);
    let x2 = (x + w).min(fb.width);
    let y2 = (y + h).min(fb.height);
    if x2 <= x1 || y2 <= y1 {
        return;
    }
    for row in y1..y2 {
        blit_row(&fb, x1, row, x2 - x1);
    }
}

/// Paint the wallpaper into a render target (only its clip is touched).
pub fn paint_into(target: &crate::display::fb::FramebufferInfo) {
    let width = target.clip_x1.saturating_sub(target.clip_x0);
    for y in target.clip_y0..target.clip_y1 {
        blit_row(target, target.clip_x0, y, width);
    }
}

/// Pixels of a row handled at a time, to keep the stack frame small.
const ROW_CHUNK: usize = 256;

/// Copy `width` wallpaper pixels of row `y`, from column `x0`, to the target.
fn blit_row(fb: &crate::display::fb::FramebufferInfo, x0: u32, y: u32, width: u32) {
    let mut chunk = [0u32; ROW_CHUNK];
    let mut done = 0;
    while done < width {
        let len = (width - done).min(ROW_CHUNK as u32);
        stored_row(x0 + done, y, &mut chunk[..len as usize]);
        graphics::blit_stored(fb, x0 + done, y, &chunk[..len as usize], len, 1);
        done += len;
    }
}

/// Status line describing the current wallpaper.
///
/// `wallpaper: source=<gradient:NAME|image:PATH> mode=<fill|fit|center|stretch>
/// scaled=<W>x<H> decode_ms=<n> scale_ms=<n>` (`scaled=0x0` for a gradient).
pub fn status_line() -> String {
    let (source, mode, scaled_w, scaled_h) = unsafe {
        match PICTURE.as_ref() {
            Some(p) => (
                format!("image:{}", p.path),
                p.mode.as_str(),
                CACHE_W,
                CACHE_H,
            ),
            None => {
                let p = active();
                (format!("gradient:{}", p.name), "fill", 0, 0)
            }
        }
    };
    let mut s = String::new();
    let _ = write!(
        s,
        "wallpaper: source={source} mode={mode} scaled={scaled_w}x{scaled_h} decode_ms={} scale_ms={}",
        unsafe { DECODE_MS },
        unsafe { SCALE_MS }
    );
    s
}

/// Shell command handler for `wallpaper` (both shell dispatch sites call
/// this one function).
///
/// Supported forms:
/// * `wallpaper` — cycle to the next preset
/// * `wallpaper <preset>` — switch to a gradient preset by name
/// * `wallpaper image <path> [mode]` — set a picture wallpaper (default
///   `fill`); prints the status line or `wallpaper: error: <e>`
/// * `wallpaper mode <mode>` — re-decode the current picture in a new mode
/// * `wallpaper status` — print the status line
pub fn shell_command(args: &[&str]) -> String {
    if args.is_empty() || args[0] != "wallpaper" {
        return "wallpaper: error: bad command".to_string();
    }
    if args.len() == 1 {
        next();
        return format!("wallpaper: {}", active().name);
    }
    match args[1] {
        "image" => shell_image(args),
        "mode" => shell_mode(args),
        "status" => status_line(),
        name => {
            if set_by_name(name) {
                format!("wallpaper: {}", active().name)
            } else {
                format!("wallpaper: error: '{name}' not found")
            }
        }
    }
}

/// Handle `wallpaper image <path> [mode]`.
fn shell_image(args: &[&str]) -> String {
    if args.len() < 3 {
        return "wallpaper: error: usage: wallpaper image <path> [mode]".to_string();
    }
    let path = args[2];
    let mode = args
        .get(3)
        .and_then(|m| FitMode::parse(m))
        .unwrap_or(FitMode::Fill);
    match set_picture(path, mode) {
        Ok(()) => status_line(),
        Err(e) => format!("wallpaper: error: {e}"),
    }
}

/// Handle `wallpaper mode <mode>`.
fn shell_mode(args: &[&str]) -> String {
    if args.len() < 3 {
        return "wallpaper: error: usage: wallpaper mode <fill|fit|center|stretch>".to_string();
    }
    match FitMode::parse(args[2]) {
        Some(mode) => match set_mode(mode) {
            Ok(()) => status_line(),
            Err(e) => format!("wallpaper: error: {e}"),
        },
        None => format!("wallpaper: error: invalid mode '{}'", args[2]),
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn corrupt_picture_falls_back_to_gradient() {
        /// A PNG signature followed by bytes that are not a PNG chunk.
        const CORRUPT_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\xff\xff\xff\xffjunk";
        let _guard = crate::test_support::serial_guard();
        vfs::init();
        vfs::write_file("/tmp/corrupt.png", CORRUPT_PNG).unwrap();
        let err = set_picture("/tmp/corrupt.png", FitMode::Fill).unwrap_err();
        assert!(matches!(err, WallpaperError::Decode(_)), "{err}");
        assert!(status_line().starts_with("wallpaper: source=gradient:"));
    }

    #[test]
    fn status_line_shows_gradient_by_default() {
        let line = status_line();
        assert!(line.starts_with("wallpaper: source=gradient:"));
        assert!(line.contains("scaled=0x0"));
    }

    #[test]
    fn cached_row_copy_starts_at_the_requested_column() {
        let cache: [u32; 8] = [0, 1, 2, 3, 10, 11, 12, 13];
        let mut dst = [0; 2];
        copy_cached_row(&cache, 4, 2, 1, &mut dst);
        assert_eq!(dst, [12, 13]);
    }

    #[test]
    fn fit_mode_parse_roundtrip_reexported() {
        assert_eq!(FitMode::parse("fit"), Some(FitMode::Fit));
        assert_eq!(FitMode::parse("bogus"), None);
    }
}
