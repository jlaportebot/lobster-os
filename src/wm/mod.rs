//! Window Manager for LobsterOS
//!
//! Provides a tiling+floating hybrid window manager with:
//! - Compositor: damage-tracked scene composition of per-window surfaces
//! - Window management: create, destroy, move, resize, focus
//! - Theme engine: colors, fonts, spacing, rounded corners
//! - Widget toolkit: buttons, labels, text inputs, scrollbars, panels
//! - Desktop Panel: taskbar, app launcher, system tray, clock
//! - Application Launcher: .desktop file parsing and app launching
//! - Input bridge: routes USB HID keyboard/mouse events to windows
//!
//! All rendering goes through `display::graphics` primitives.

pub mod alt_tab;
pub mod area_select;
pub mod calendar;
pub use crate::clipboard;
pub mod close_guard;
pub mod compositor;
pub mod config;
pub mod context_menu;
pub mod controls;
pub mod cursor;
pub mod desktop_files;
pub mod desktop_icons;
pub mod desktop_layout;
pub mod dialog;
pub mod dirty;
pub mod display_change;
pub mod event_router;
pub mod frame_probe;
pub mod greeter;
pub mod gui_shell;
pub mod hit_region;
pub mod input;
pub mod launcher;
pub mod lock;
pub mod notifications;
pub mod panel;
pub mod panel_layout;
pub mod popup_list;
pub mod scene;
pub mod scrollpos;
pub mod shortcuts;
pub mod start_menu;
pub mod theme;
pub mod title_bar;
pub mod tray_popups;
pub mod user_windows;
pub mod wallpaper;
pub mod widget;
pub mod window;
pub mod window_frame;
pub mod workspace;

use crate::println;

/// Initialize the window manager
pub fn init() {
    let fb = crate::display::fb::get_info();
    if fb.width == 0 {
        println!("[wm] No framebuffer — window manager disabled");
        return;
    }
    println!(
        "[wm] FB info: {}x{} @ {}bpp, virt={:#018x}",
        fb.width, fb.height, fb.bpp, fb.virt_addr
    );
    println!("[wm] Step 1: compositor::init...");
    compositor::init();
    println!("[wm] Step 2: window::init...");
    window::init();
    println!("[wm] Step 3: theme::init...");
    theme::init();
    println!("[wm] Step 4: workspace::init...");
    workspace::init();
    println!("[wm] Step 5: input::init...");
    input::init();
    println!("[wm] Step 6: panel::init...");
    panel::init(&fb);
    println!("[wm] Step 6b: desktop_icons::init...");
    desktop_icons::init();
    println!("[wm] Step 6c: dialog::init...");
    dialog::init();
    println!(
        "[wm] Window manager initialized ({}x{})",
        fb.width, fb.height
    );
}

/// Microseconds between terminal repaints when idle (cursor blink cadence).
#[cfg(feature = "qemu_raspi5b")]
const TERMINAL_IDLE_US: u64 = 250_000;
/// Microseconds between monitor repaints when idle (graphs update at 2 Hz).
#[cfg(feature = "qemu_raspi5b")]
const MONITOR_IDLE_US: u64 = 500_000;
/// The panel (clock, task list) is recomposed at least this often.
#[cfg(feature = "qemu_raspi5b")]
const PANEL_REFRESH_US: u64 = 1_000_000;

#[cfg(feature = "qemu_raspi5b")]
static LAST_TERMINAL_US: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "qemu_raspi5b")]
static LAST_MONITOR_US: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "qemu_raspi5b")]
static LAST_PANEL_US: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[cfg(feature = "qemu_raspi5b")]
fn due(last: &core::sync::atomic::AtomicU64, period_us: u64, now_us: u64) -> bool {
    use core::sync::atomic::Ordering;
    let prev = last.load(Ordering::Relaxed);
    if now_us.saturating_sub(prev) >= period_us {
        last.store(now_us, Ordering::Relaxed);
        true
    } else {
        false
    }
}

/// Run one app's window renderer, then stop redirecting drawing to its
/// surface.
fn render_app(render: fn(&crate::display::fb::FramebufferInfo)) {
    let screen = crate::display::fb::device_info();
    render(&screen);
    scene::end_window_render();
}

/// Redraw the built-in apps whose content may have changed into their
/// window surfaces. `content_dirty` forces every app to redraw.
fn render_apps(content_dirty: bool) {
    let now_us = crate::arch::timer::Timer::system_time_us();
    if content_dirty || due(&LAST_TERMINAL_US, TERMINAL_IDLE_US, now_us) {
        render_app(crate::apps::terminal::render_to_windows);
    }
    if content_dirty || due(&LAST_MONITOR_US, MONITOR_IDLE_US, now_us) {
        render_app(crate::apps::sysmon::render_to_windows);
        render_app(crate::apps::process_manager::render_to_windows);
        render_app(crate::apps::task_manager::render_to_windows);
    }
    if content_dirty {
        render_app(crate::apps::calculator::render_to_windows);
        render_app(crate::apps::files::render_to_windows);
        render_app(crate::apps::browser::render_to_windows);
        render_app(crate::apps::editor::render_to_windows);
        render_app(crate::apps::notes::render_to_windows);
        render_app(crate::apps::welcome::render_to_windows);
        render_app(crate::apps::settings::render_settings_window);
        render_app(crate::apps::app_store::render_window);
        render_app(crate::apps::help::render_help_window);
        render_app(crate::apps::clock::render_clock_window);
        render_app(crate::apps::image_viewer::bmp_view::render_to_windows);
        render_app(crate::wm::user_windows::render_to_windows);
    }
}

/// Damage the screen areas whose content changes without an input event.
fn damage_live_regions(content_dirty: bool) {
    let screen = crate::display::fb::device_info();
    let panel_h = panel::PANEL_HEIGHT;
    let now_us = crate::arch::timer::Timer::system_time_us();
    if content_dirty || due(&LAST_PANEL_US, PANEL_REFRESH_US, now_us) {
        scene::damage(scene::Rect::from_xywh(
            0,
            screen.height.saturating_sub(panel_h),
            screen.width,
            panel_h,
        ));
    }
    let overlay_open = start_menu::is_open()
        || tray_popups::is_open()
        || alt_tab::is_visible()
        || context_menu::is_visible();
    let pointer_moved = input::poll_count() > 0;
    // Popups track hover and selection, and toasts animate on their own.
    if (overlay_open && (content_dirty || pointer_moved)) || notifications::needs_redraw() {
        scene::damage_all();
    }
}

/// Deliver pending input and mark content dirty when it may have changed.
fn pump_scene_input(user_only: bool) {
    if user_only {
        input::pump_events_user_only();
    } else {
        input::pump_events();
    }
    // Only keys and buttons change app content; pointer motion alone just
    // moves the cursor (drags damage the scene through move/resize).
    if input::poll_count() > 0 && input::action_count() > 0 {
        dirty::mark();
    }
}

/// One frame: input, app redraws, then composition of what changed.
fn tick_frame(user_only: bool) {
    let device = crate::display::fb::device_info();
    if device.width == 0 {
        return;
    }
    if !scene::is_active() {
        scene::init();
    }
    cursor::restore_software_cursor(&device);
    pump_scene_input(user_only);

    if lock::take_redraw() {
        scene::damage_all();
    }
    let content_dirty = dirty::should_render_static();
    render_apps(content_dirty);
    if !user_only {
        crate::apps::clock::tick();
        notifications::tick();
        desktop_icons::tick();
    }
    damage_live_regions(content_dirty);
    let painted = scene::compose();
    frame_probe::painted(painted);
    cursor::draw_software_cursor(&device);
    if painted > 0 && crate::display::splash::is_done() {
        crate::display::splash::announce_desktop_ready_if_pending();
    }
}

/// A frame that only draws and follows the pointer: no key starts anything.
pub fn tick_drawing_only() {
    #[cfg(feature = "qemu_raspi5b")]
    tick_scene(true);
    #[cfg(not(feature = "qemu_raspi5b"))]
    tick_hardware();
}

/// Run one frame of the window manager: poll input, update, composite
pub fn tick() {
    // Reentrancy guard: sys_sleep pumps ticks from inside a syscall that
    // was itself called from a tick-driven shell path. A nested tick only
    // routes input to user windows and recomposes; it must not re-run
    // shell/panel input handling.
    static IN_TICK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    let is_nested = IN_TICK.swap(true, core::sync::atomic::Ordering::Relaxed);

    tick_frame(is_nested);

    if !is_nested {
        IN_TICK.store(false, core::sync::atomic::Ordering::Relaxed);
    }
}

/// Handle keyboard shortcuts (called from input module)
pub fn handle_shortcut(scancode: u8) {
    handle_shortcut_ext(scancode, false);
}

/// Handle keyboard shortcuts with explicit `E0` extended-scancode flag.
pub fn handle_shortcut_ext(scancode: u8, extended: bool) {
    use crate::usb::hid;
    use crate::wm::shortcuts::Shortcut;
    use crate::wm::window::SnapPosition;

    let Some(action) = shortcuts::lookup_with_modifiers(
        scancode,
        hid::gui_held(),
        hid::alt_held(),
        hid::shift_held(),
        extended,
    ) else {
        return;
    };
    let focused = window::focused_id();
    match action {
        Shortcut::ShowDesktop => {
            for id in 1..=window::max_id() {
                if window::exists(id) {
                    window::minimize(id);
                }
            }
        }
        Shortcut::SnapLeft if focused != 0 => window::snap(focused, SnapPosition::Left),
        Shortcut::SnapRight if focused != 0 => window::snap(focused, SnapPosition::Right),
        Shortcut::Maximize if focused != 0 => window::snap(focused, SnapPosition::Full),
        Shortcut::Minimize if focused != 0 => window::restore_or_minimize(focused),
        Shortcut::CloseWindow if focused != 0 => window::request_close(focused),
        Shortcut::Workspace(index) => workspace::switch_to(index),
        Shortcut::ScreenshotScreen => save_screenshot(None),
        Shortcut::ScreenshotArea => area_select::begin(),
        Shortcut::ScreenshotWindow => {
            let region = window::get(focused).map(|w| (w.x, w.y, w.w, w.h));
            save_screenshot(region);
        }
        _ => {}
    }
}

/// Capture the framebuffer (or a sub-rectangle) as a PNG in `~/Pictures`.
pub(crate) fn save_screenshot(region: Option<(u32, u32, u32, u32)>) {
    let fb = crate::display::fb::get_info();
    let (rx, ry, rw, rh) = match region {
        Some((x, y, w, h)) if w > 0 && h > 0 => (
            x.min(fb.width),
            y.min(fb.height),
            w.min(fb.width.saturating_sub(x)),
            h.min(fb.height.saturating_sub(y)),
        ),
        _ => (0, 0, fb.width, fb.height),
    };
    if rw == 0 || rh == 0 || fb.virt_addr == 0 {
        return;
    }
    let mut pixels = alloc::vec::Vec::with_capacity((rw as usize).saturating_mul(rh as usize));
    let pitch_px = fb.pitch / 4;
    for dy in 0..rh {
        let row_base = ((ry + dy) * pitch_px + rx) as usize;
        for dx in 0..rw {
            let addr = fb.virt_addr + ((row_base + dx as usize) * 4) as u64;
            // SAFETY: `rx + rw <= fb.width` and `ry + rh <= fb.height` within the mapped framebuffer.
            let px = unsafe { core::ptr::read_volatile(addr as *const u32) };
            pixels.push(px);
        }
    }
    let png = crate::display::png_encode::encode_argb(rw, rh, &pixels);
    let secs = crate::arch::ArchTimer::uptime_ms() / 1000;
    let path = shortcuts::screenshot_path(secs);
    let _ = crate::fs::vfs::mkdir("/home/user/Pictures");
    if crate::apps::save::write_or_notify("Screenshot", &path, &png) {
        notifications::info("Screenshot", &path);
    }
}
