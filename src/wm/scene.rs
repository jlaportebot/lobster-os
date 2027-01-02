//! Scene compositor.
//!
//! Every window owns an off-screen surface. Apps draw into their surface
//! (through [`window_target`]) using ordinary screen coordinates; nothing
//! but this module writes window pixels to the screen. A frame is built
//! into a back buffer — wallpaper, desktop icons, windows bottom-to-top with
//! their shadows ([`paint`]), then the shell overlays — and only the damaged
//! rectangles are rebuilt and copied to the device framebuffer, so stacking is
//! always correct and the screen never shows a half-drawn frame.
//!
//! Surfaces hold framebuffer-native premultiplied `0xAABBGGRR` pixels
//! (matching `graphics::fx`): 0 is transparent, drawing primitives write
//! opaque pixels, and each `Surface`/`WindowView` carries an explicit `stride`
//! (in pixels). Wayland K8 `WL_SHM_FORMAT_ARGB8888` (`0xAARRGGBB`) clients
//! convert once on upload via `display::simd::copy_argb8888_to_fb_row`.

use alloc::vec::Vec;

pub mod anim;
mod corners;
mod motion;
mod paint;
#[cfg(all(test, feature = "std"))]
mod paint_tests;
mod region;
mod shadow;

pub use anim::Motion;
use anim::Pose;
use motion::{Motions, Subject};
use paint::{Edge, WindowView};
pub use region::{DamageList, Rect};
use shadow::Shadow;

use crate::display::fb::{self, FramebufferInfo};
use crate::display::graphics;
use crate::wm::{compositor, theme, window};

/// Windows painted in one frame, the fading ones included.
const MAX_VIEWS: usize = 2 * compositor::MAX_LAYERS;

/// Tint and strength of the drag-to-edge snap preview.
const SNAP_PREVIEW_COLOR: u32 = 0x007ACC;
const SNAP_PREVIEW_ALPHA: u8 = 90;

/// One window's off-screen pixels.
struct Surface {
    window_id: u32,
    width: u32,
    height: u32,
    stride: u32,
    pixels: Vec<u32>,
    /// Every pixel has full alpha, so the window hides what is under it.
    is_opaque: bool,
    /// Drawn to since `is_opaque` was last measured.
    is_stale: bool,
}

/// Fallible zeroed pixel buffer allocation (returns `None` on OOM).
fn alloc_pixels(count: usize) -> Option<Vec<u32>> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(count).ok()?;
    buf.resize(count, 0);
    Some(buf)
}

impl Surface {
    fn measure(&mut self) {
        if self.is_stale {
            self.is_opaque = self.pixels.iter().all(|pixel| pixel >> 24 == 0xFF);
            self.is_stale = false;
        }
    }
}

struct Shadows {
    focused: Shadow,
    unfocused: Shadow,
}

struct Scene {
    screen_w: u32,
    screen_h: u32,
    back: Vec<u32>,
    surfaces: Vec<Surface>,
    damage: DamageList,
    shadows: Shadows,
    /// The window painted with the focused look in the last frame.
    focused: u32,
    motions: Motions,
    scratch: Scratch,
}

/// `(stacking order, window id, animated pose)` of a window to paint.
type Order = Vec<(u32, u32, Option<Pose>)>;

/// The lists a frame is built from. They live on the heap, reserved once: on
/// the stack they would be 10 KiB, and a frame must not allocate.
struct Scratch {
    /// Windows to paint, bottom-most first; empty between frames.
    views: Vec<WindowView<'static>>,
    /// The same windows while they are being sorted.
    order: Order,
}

impl Scratch {
    fn new() -> Self {
        Self {
            views: Vec::with_capacity(MAX_VIEWS),
            order: Vec::with_capacity(MAX_VIEWS),
        }
    }
}

/// Empty the list and give it back for the next frame: collecting an emptied
/// vector's own iterator into the same element layout keeps its buffer.
// `filter` would keep the lifetime of the elements; only a new element type
// (the same one, borrowing for longer) frees the list from this frame.
#[allow(clippy::unnecessary_filter_map)]
fn recycle(mut views: Vec<WindowView<'_>>) -> Vec<WindowView<'static>> {
    views.clear();
    views.into_iter().filter_map(|_| None).collect()
}

struct SceneSlot(core::cell::UnsafeCell<Option<Scene>>);

// SAFETY: `Scene` is created once by `init` and only accessed from the
// kernel's single render thread (the main loop and syscalls it runs).
unsafe impl Sync for SceneSlot {}

static SCENE: SceneSlot = SceneSlot(core::cell::UnsafeCell::new(None));

fn scene() -> Option<&'static mut Scene> {
    // SAFETY: single render-thread owner invariant documented on `SceneSlot`.
    unsafe { (*SCENE.0.get()).as_mut() }
}

/// Create (or re-create after a mode change) the back buffer.
pub fn init() {
    let screen = fb::device_info();
    if screen.width == 0 || screen.height == 0 {
        return;
    }
    let pixel_count = screen.width as usize * screen.height as usize;
    let (surfaces, motions) = scene()
        .map(|old| {
            (
                core::mem::take(&mut old.surfaces),
                core::mem::take(&mut old.motions),
            )
        })
        .unwrap_or_default();
    let mut damage = DamageList::new();
    damage.add(Rect::from_xywh(0, 0, screen.width, screen.height));
    let Some(back) = alloc_pixels(pixel_count) else {
        return;
    };
    let new_scene = Scene {
        screen_w: screen.width,
        screen_h: screen.height,
        back,
        surfaces,
        damage,
        shadows: Shadows {
            focused: Shadow::new(shadow::FOCUSED),
            unfocused: Shadow::new(shadow::UNFOCUSED),
        },
        focused: 0,
        motions,
        scratch: Scratch::new(),
    };
    // SAFETY: single render thread; see `scene`.
    unsafe {
        *SCENE.0.get() = Some(new_scene);
    }
}

/// True once the compositor owns the screen.
#[must_use]
pub fn is_active() -> bool {
    scene().is_some()
}

/// Mark a screen rectangle as needing recomposition.
pub fn damage(rect: Rect) {
    if let Some(scene) = scene() {
        let clamped = rect.clamp_to(scene.screen_w, scene.screen_h);
        scene.damage.add(clamped);
    }
}

/// Mark the whole screen as needing recomposition.
pub fn damage_all() {
    if let Some(scene) = scene() {
        let full = Rect::from_xywh(0, 0, scene.screen_w, scene.screen_h);
        scene.damage.add(full);
    }
}

/// Damage the screen area of a window at `bounds`, shadow included.
pub fn damage_window_area(bounds: Rect) {
    let (w, h) = (bounds.x1 - bounds.x0, bounds.y1 - bounds.y0);
    damage(shadow::damage_extent(bounds.x0, bounds.y0, w, h));
}

/// Damage a local sub-rectangle inside a window (e.g. a blinking caret)
/// without repainting the entire window and its shadow.
pub fn damage_window_rect(window_id: u32, local: Rect) {
    if let Some((x, y, w, h)) = window::get_info(window_id) {
        let screen_rect = Rect {
            x0: x.saturating_add(local.x0.min(w)),
            y0: y.saturating_add(local.y0.min(h)),
            x1: x.saturating_add(local.x1.min(w)),
            y1: y.saturating_add(local.y1.min(h)),
        };
        damage(screen_rect);
    }
}

/// Damage the area a window occupies (call before and after moving it).
pub fn damage_window(window_id: u32) {
    if let Some((x, y, w, h)) = window::get_info(window_id) {
        damage(shadow::damage_extent(x, y, w, h));
    }
}

/// The window's surface, created or resized to `size`; returns its index and
/// the size it had before.
fn surface_for(
    surfaces: &mut Vec<Surface>,
    window_id: u32,
    size: (u32, u32),
) -> Option<(usize, (u32, u32))> {
    let index = match surfaces.iter().position(|s| s.window_id == window_id) {
        Some(index) => index,
        None => {
            let pixels = alloc_pixels(size.0 as usize * size.1 as usize)?;
            surfaces.push(Surface {
                window_id,
                width: size.0,
                height: size.1,
                stride: size.0,
                pixels,
                is_opaque: false,
                is_stale: true,
            });
            surfaces.len() - 1
        }
    };
    let surface = &mut surfaces[index];
    let old = (surface.width, surface.height);
    if old != size {
        surface.pixels = alloc_pixels(size.0 as usize * size.1 as usize)?;
        (surface.width, surface.height) = size;
        surface.stride = size.0;
    }
    Some((index, old))
}

/// The render target for a window's content. Drawing uses screen
/// coordinates; pixels land in the window's surface, and the window is
/// marked damaged. Falls back to `fallback` when the compositor is off.
#[must_use]
pub fn window_target(window_id: u32, fallback: &FramebufferInfo) -> FramebufferInfo {
    // Clear hit regions at the start of each frame for this window (O2.2)
    crate::wm::hit_region::clear(window_id);
    let Some((x, y, w, h)) = window::get_info(window_id) else {
        return *fallback;
    };
    let Some(scene) = scene() else {
        return *fallback;
    };
    if w == 0 || h == 0 {
        return fallback.clipped(0, 0, 0, 0);
    }
    // Skip hidden/minimised windows so the 1 s heartbeat does not damage them.
    if compositor::layer(window_id).is_some_and(|l| !l.visible) {
        return fallback.clipped(0, 0, 0, 0);
    }
    let Some((surface_index, old)) = surface_for(&mut scene.surfaces, window_id, (w, h)) else {
        return fallback.clipped(0, 0, 0, 0);
    };
    // A resized surface may have been larger than the window is now.
    for (width, height) in [old, (w, h)] {
        let extent = shadow::damage_extent(x, y, width, height);
        scene
            .damage
            .add(extent.clamp_to(scene.screen_w, scene.screen_h));
    }
    let surface = &mut scene.surfaces[surface_index];
    surface.is_stale = true;
    let screen = fb::device_info();
    // SAFETY: the surface holds exactly w*h pixels and lives in the scene
    // until the window is released; targets are used within one render call.
    let target = unsafe { screen.surface(surface.pixels.as_mut_ptr(), x, y, w, h) };
    // Apps that fetch the framebuffer themselves (fb::get_info) must land in
    // the surface too; `end_window_render` undoes the redirect.
    fb::set_render_target(Some(target));
    target
}

/// End of an app's render call: stop redirecting `fb::get_info`.
pub fn end_window_render() {
    fb::set_render_target(None);
}

/// Forget a window's surface (call when the window is destroyed, while it is
/// still in the stack). A visible one is kept until it has faded out.
pub fn release_window(window_id: u32) {
    damage_window(window_id);
    animate(window_id, Motion::Close, Rect::EMPTY);
    if let Some(scene) = scene() {
        if scene.motions.get(window_id).is_none() {
            scene.surfaces.retain(|s| s.window_id != window_id);
        }
    }
}

/// Animate a window of the stack. `other` is its old place for
/// [`Motion::Morph`] and its taskbar button for minimise and restore. A window
/// leaving must still be visible, one arriving already be.
pub fn animate(window_id: u32, motion: Motion, other: Rect) {
    let Some(layer) = compositor::layer(window_id) else {
        return;
    };
    let Some(scene) = scene() else {
        return;
    };
    if crate::wm::config::reduced_motion() || !layer.visible {
        if let Some(pose) = scene.motions.cancel(window_id) {
            damage_pose(pose);
        }
        return;
    }
    let subject = Subject {
        id: window_id,
        window: Rect::from_xywh(layer.x, layer.y, layer.w, layer.h),
        other,
        z_order: layer.z_order,
    };
    let now = crate::arch::ArchTimer::uptime_ms();
    scene.motions.start(subject, motion, now);
}

fn damage_pose(pose: Pose) {
    damage_window_area(pose.rect);
}

/// Move the animations on, damaging where each window was and now is.
fn advance_motions(scene: &mut Scene, now_ms: u64) {
    let Scene {
        motions,
        surfaces,
        damage,
        screen_w,
        screen_h,
        ..
    } = scene;
    motions.advance(
        now_ms,
        |rect| {
            let (w, h) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
            let extent = shadow::damage_extent(rect.x0, rect.y0, w, h);
            damage.add(extent.clamp_to(*screen_w, *screen_h));
        },
        |track| {
            if track.motion == Motion::Close {
                surfaces.retain(|s| s.window_id != track.id);
            }
        },
    );
}

/// A window filling the top of the screen down to at least the panel, against
/// a side: maximised or snapped. It gets square corners.
fn is_docked(window: Rect, screen: (u32, u32)) -> bool {
    let full_height = screen.1.saturating_sub(crate::wm::panel::PANEL_HEIGHT);
    let at_side = window.x0 == 0 || window.x1 >= screen.0;
    window.y0 == 0 && window.y1 >= full_height && at_side
}

/// Damage both windows whose look changes when the focus moves.
fn follow_focus() {
    let now = window::focused_id();
    let Some(before) = scene().map(|scene| core::mem::replace(&mut scene.focused, now)) else {
        return;
    };
    if before != now {
        damage_window(before);
        damage_window(now);
    }
}

/// Fill `views` with the windows to paint, bottom-most first: the visible
/// ones of the stack and those still fading away. Returns how many.
#[inline(never)]
fn window_views<'a>(
    scene_parts: (&'a [Surface], &'a Shadows, &Motions),
    focused: u32,
    screen: (u32, u32),
    (order, views): (&mut Order, &mut Vec<WindowView<'a>>),
) {
    let (surfaces, shadows, motions) = scene_parts;
    let layers = compositor::visible_layers_bottom_to_top();
    let resting = layers.iter().map(|layer| {
        let bounds = Rect::from_xywh(layer.x, layer.y, layer.w, layer.h);
        // A window moved since its animation began is shown where it is.
        let pose = motions
            .get(layer.id)
            .filter(|track| !track.motion.is_leaving() && track.anim.to.rect == bounds)
            .map(|track| track.pose);
        (layer.z_order, layer.id, pose)
    });
    let leaving = motions
        .tracks()
        .iter()
        .filter(|track| track.motion.is_leaving())
        .map(|track| (track.z_order, track.id, Some(track.pose)));
    order.clear();
    order.extend(resting.chain(leaving).take(MAX_VIEWS));
    order.sort_unstable_by_key(|entry| entry.0);
    for &(_, id, pose) in order.iter() {
        let Some(surface) = surfaces.iter().find(|s| s.window_id == id) else {
            continue;
        };
        let pose = pose.unwrap_or_else(|| {
            let layer = layers.iter().find(|layer| layer.id == id);
            let (x, y) = layer.map_or((0, 0), |layer| (layer.x, layer.y));
            Pose::solid(Rect::from_xywh(x, y, surface.width, surface.height))
        });
        views.push(view_of(surface, shadows, pose, id == focused, screen));
    }
}

fn view_of<'a>(
    surface: &'a Surface,
    shadows: &'a Shadows,
    pose: Pose,
    is_focused: bool,
    screen: (u32, u32),
) -> WindowView<'a> {
    let theme = theme::current();
    let (color, shadow) = if is_focused {
        (theme.win_border, &shadows.focused)
    } else {
        (theme.win_border_unfocused, &shadows.unfocused)
    };
    let rect = pose.rect;
    let source = (surface.width, surface.height);
    let (w, h) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
    WindowView {
        x: rect.x0,
        y: rect.y0,
        w,
        h,
        source,
        stride: surface.stride,
        alpha: pose.alpha,
        pixels: &surface.pixels,
        is_opaque: surface.is_opaque,
        is_rounded: !is_docked(rect, screen),
        edge: Edge { color, alpha: 255 },
        shadow,
    }
}

/// Blend the drag-to-edge snap preview, if one is showing, between the
/// windows and the shell overlays.
fn draw_snap_preview(target: &FramebufferInfo) {
    let Some((x, y, w, h)) = window::snap_preview() else {
        return;
    };
    graphics::blend_rect(target, x, y, w, h, SNAP_PREVIEW_COLOR, SNAP_PREVIEW_ALPHA);
}

/// Shell layers drawn above the windows.
#[inline(never)]
fn draw_overlays(target: &FramebufferInfo) {
    crate::wm::panel::draw(target);
    crate::wm::start_menu::draw(target);
    crate::wm::tray_popups::draw(target);
    crate::wm::alt_tab::draw(target);
    crate::wm::notifications::draw(target);
    crate::wm::popup_list::draw(target);
    crate::wm::context_menu::draw(target);
    crate::wm::dialog::draw(target);
    crate::wm::area_select::draw(target);
}

/// Copy a finished rectangle of the back buffer to the device.
fn present(back: &[u32], screen_w: u32, device: &FramebufferInfo, rect: &Rect) {
    let width = screen_w as usize;
    for row in rect.y0..rect.y1 {
        let start = row as usize * width + rect.x0 as usize;
        let line = &back[start..start + (rect.x1 - rect.x0) as usize];
        graphics::blit_stored(device, rect.x0, row, line, rect.x1 - rect.x0, 1);
    }
}

/// Rebuild one damaged rectangle of the back buffer.
#[inline(never)]
fn draw_frame(target: &FramebufferInfo, windows: &[WindowView]) {
    if crate::wm::lock::is_active() {
        crate::wm::lock::draw(target);
        return;
    }
    paint::compose(target, windows, &mut |background| {
        crate::wm::wallpaper::paint_into(background);
        crate::wm::desktop_icons::draw(background);
    });
    draw_snap_preview(target);
    draw_overlays(target);
}

/// Rebuild and show every damaged part of the screen. Returns how many
/// pixels were repainted.
pub fn compose() -> u64 {
    follow_focus();
    let Some(scene) = scene() else {
        return 0;
    };
    advance_motions(scene, crate::arch::ArchTimer::uptime_ms());
    if scene.damage.is_empty() {
        return 0;
    }
    scene.surfaces.iter_mut().for_each(Surface::measure);
    let device = fb::device_info();
    let size = (scene.screen_w, scene.screen_h);
    // SAFETY: the back buffer holds screen_w*screen_h pixels and outlives
    // this function; the target is dropped before `scene.back` is touched
    // through any other path.
    let back = unsafe { device.surface(scene.back.as_mut_ptr(), 0, 0, size.0, size.1) };
    let mut views: Vec<WindowView> = core::mem::take(&mut scene.scratch.views);
    let parts = (&scene.surfaces[..], &scene.shadows, &scene.motions);
    let lists = (&mut scene.scratch.order, &mut views);
    window_views(parts, scene.focused, size, lists);
    let (rects, rect_count) = scene.damage.take();
    let mut painted = 0;
    for rect in &rects[..rect_count] {
        painted += rect.area();
        let target = back.clipped(rect.x0, rect.y0, rect.x1, rect.y1);
        fb::set_render_target(Some(target));
        draw_frame(&target, &views);
        fb::set_render_target(None);
        present(&scene.back, size.0, &device, rect);
    }
    scene.scratch.views = recycle(views);
    painted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_list_keeps_its_buffer_from_frame_to_frame() {
        let views = Scratch::new().views;
        let buffer = views.as_ptr();
        let again = recycle(views);
        assert_eq!((again.as_ptr(), again.capacity()), (buffer, MAX_VIEWS));
    }

    #[test]
    fn maximised_and_snapped_windows_are_docked() {
        let screen = (1920, 1080);
        let usable = 1080 - crate::wm::panel::PANEL_HEIGHT;
        assert!(is_docked(Rect::from_xywh(0, 0, 1920, usable), screen));
        assert!(is_docked(Rect::from_xywh(960, 0, 960, 1080), screen));
        assert!(!is_docked(Rect::from_xywh(0, 0, 640, 480), screen));
        assert!(!is_docked(Rect::from_xywh(300, 0, 640, usable), screen));
    }
}
