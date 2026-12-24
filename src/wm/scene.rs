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
//! Surfaces hold premultiplied ARGB in the framebuffer's channel order: 0 is
//! transparent, and drawing primitives write opaque pixels.

use alloc::vec::Vec;

mod corners;
mod paint;
#[cfg(all(test, feature = "std"))]
mod paint_tests;
mod region;
mod shadow;

use paint::{Edge, WindowView};
pub use region::{DamageList, Rect};
use shadow::Shadow;

use crate::display::fb::{self, FramebufferInfo};
use crate::display::graphics;
use crate::wm::{compositor, theme, window};

/// Tint and strength of the drag-to-edge snap preview.
const SNAP_PREVIEW_COLOR: u32 = 0x007ACC;
const SNAP_PREVIEW_ALPHA: u8 = 90;

/// One window's off-screen pixels.
struct Surface {
    window_id: u32,
    width: u32,
    height: u32,
    pixels: Vec<u32>,
    /// Every pixel has full alpha, so the window hides what is under it.
    is_opaque: bool,
    /// Drawn to since `is_opaque` was last measured.
    is_stale: bool,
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
}

static mut SCENE: Option<Scene> = None;

fn scene() -> Option<&'static mut Scene> {
    // SAFETY: the scene is created once by `init` and only touched from the
    // kernel's single render thread (the main loop and syscalls it runs).
    unsafe { (*core::ptr::addr_of_mut!(SCENE)).as_mut() }
}

/// Create (or re-create after a mode change) the back buffer.
pub fn init() {
    let screen = fb::device_info();
    if screen.width == 0 || screen.height == 0 {
        return;
    }
    let pixel_count = screen.width as usize * screen.height as usize;
    let surfaces = scene()
        .map(|old| core::mem::take(&mut old.surfaces))
        .unwrap_or_default();
    let mut damage = DamageList::new();
    damage.add(Rect::from_xywh(0, 0, screen.width, screen.height));
    let new_scene = Scene {
        screen_w: screen.width,
        screen_h: screen.height,
        back: alloc::vec![0u32; pixel_count],
        surfaces,
        damage,
        shadows: Shadows {
            focused: Shadow::new(shadow::FOCUSED),
            unfocused: Shadow::new(shadow::UNFOCUSED),
        },
        focused: 0,
    };
    // SAFETY: single render thread; see `scene`.
    unsafe {
        *core::ptr::addr_of_mut!(SCENE) = Some(new_scene);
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
) -> (usize, (u32, u32)) {
    let index = match surfaces.iter().position(|s| s.window_id == window_id) {
        Some(index) => index,
        None => {
            surfaces.push(Surface {
                window_id,
                width: size.0,
                height: size.1,
                pixels: alloc::vec![0u32; size.0 as usize * size.1 as usize],
                is_opaque: false,
                is_stale: true,
            });
            surfaces.len() - 1
        }
    };
    let surface = &mut surfaces[index];
    let old = (surface.width, surface.height);
    if old != size {
        surface.pixels = alloc::vec![0u32; size.0 as usize * size.1 as usize];
        (surface.width, surface.height) = size;
    }
    (index, old)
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
    let (surface_index, old) = surface_for(&mut scene.surfaces, window_id, (w, h));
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

/// Forget a window's surface (call when the window is destroyed, while its
/// geometry is still known so the vacated area gets repainted).
pub fn release_window(window_id: u32) {
    damage_window(window_id);
    if let Some(scene) = scene() {
        scene.surfaces.retain(|s| s.window_id != window_id);
    }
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

/// Fill `views` with the visible windows that have a surface, bottom-most
/// first; returns how many there are.
fn window_views<'a>(
    surfaces: &'a [Surface],
    shadows: &'a Shadows,
    focused: u32,
    screen: (u32, u32),
    views: &mut [WindowView<'a>],
) -> usize {
    let theme = theme::current();
    let mut count = 0;
    for layer in compositor::visible_layers_bottom_to_top().iter() {
        let Some(surface) = surfaces.iter().find(|s| s.window_id == layer.id) else {
            continue;
        };
        let (color, shadow) = if layer.id == focused {
            (theme.win_border, &shadows.focused)
        } else {
            (theme.win_border_unfocused, &shadows.unfocused)
        };
        let bounds = Rect::from_xywh(layer.x, layer.y, surface.width, surface.height);
        views[count] = WindowView {
            x: layer.x,
            y: layer.y,
            w: surface.width,
            h: surface.height,
            pixels: &surface.pixels,
            is_opaque: surface.is_opaque,
            is_rounded: !is_docked(bounds, screen),
            edge: Edge { color, alpha: 255 },
            shadow,
        };
        count += 1;
    }
    count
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
fn draw_overlays(target: &FramebufferInfo) {
    crate::wm::panel::draw(target);
    crate::wm::start_menu::draw(target);
    crate::wm::tray_popups::draw(target);
    crate::wm::alt_tab::draw(target);
    crate::wm::notifications::draw(target);
    crate::wm::popup_list::draw(target);
    crate::wm::context_menu::draw(target);
    crate::wm::dialog::draw(target);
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

/// Rebuild and show every damaged part of the screen. Returns true if
/// anything was drawn.
pub fn compose() -> bool {
    follow_focus();
    let Some(scene) = scene() else {
        return false;
    };
    if scene.damage.is_empty() {
        return false;
    }
    scene.surfaces.iter_mut().for_each(Surface::measure);
    let device = fb::device_info();
    let size = (scene.screen_w, scene.screen_h);
    // SAFETY: the back buffer holds screen_w*screen_h pixels and outlives
    // this function; the target is dropped before `scene.back` is touched
    // through any other path.
    let back = unsafe { device.surface(scene.back.as_mut_ptr(), 0, 0, size.0, size.1) };
    let empty = WindowView {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
        pixels: &[],
        is_opaque: false,
        is_rounded: false,
        edge: Edge { color: 0, alpha: 0 },
        shadow: &scene.shadows.unfocused,
    };
    let mut views = [empty; compositor::MAX_LAYERS];
    let count = window_views(
        &scene.surfaces,
        &scene.shadows,
        scene.focused,
        size,
        &mut views,
    );
    let (rects, rect_count) = scene.damage.take();
    for rect in &rects[..rect_count] {
        let target = back.clipped(rect.x0, rect.y0, rect.x1, rect.y1);
        fb::set_render_target(Some(target));
        draw_frame(&target, &views[..count]);
        fb::set_render_target(None);
        present(&scene.back, size.0, &device, rect);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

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
