//! Window management — create, destroy, move, resize, focus windows
//!
//! Each window has an ID, position, size, title, and content buffer.
//! The window manager tracks focus, stacking order, and routes input
//! events to the correct window.

use crate::println;
use crate::wm::compositor;
use crate::wm::scene::{animate, Motion, Rect};
use crate::wm::title_bar::{self, Button};

/// Maximum number of windows
const MAX_WINDOWS: usize = 32;

/// Title bar height in pixels
const TITLE_BAR_H: u32 = title_bar::HEIGHT;

/// Window border width in pixels
const BORDER_W: u32 = 2;

// ─── Window State ──────────────────────────────────────────────────────

/// Window state
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WinState {
    /// Window is visible and interactive
    Normal,
    /// Window is minimized (not rendered)
    Minimized,
    /// Window is maximized (fills screen)
    Maximized,
}

/// Window structure
#[derive(Clone, Copy)]
pub struct Window {
    pub id: u32,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub state: WinState,
    pub title: [u8; 64],
    pub title_len: usize,
    pub focused: bool,
    pub active: bool,
    /// Client content area (inside borders + title bar)
    pub client_x: u32,
    pub client_y: u32,
    pub client_w: u32,
    pub client_h: u32,
    /// Fills the work area; kept while minimised.
    pub is_maximized: bool,
    /// Geometry to return to from a maximised or snapped place.
    pub saved: Option<(u32, u32, u32, u32)>,
    /// Associated terminal widget ID (if this window hosts a terminal)
    pub terminal_widget_id: Option<crate::wm::widget::WidgetId>,
}

impl Window {
    const ZERO: Window = Window {
        id: 0,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
        state: WinState::Normal,
        title: [0u8; 64],
        title_len: 0,
        focused: false,
        active: false,
        client_x: 0,
        client_y: 0,
        client_w: 0,
        client_h: 0,
        is_maximized: false,
        saved: None,
        terminal_widget_id: None,
    };

    /// Get the title as a string slice
    pub fn title_str(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len]).unwrap_or("")
    }

    /// Check if title matches exactly
    pub fn title_matches(&self, s: &str) -> bool {
        self.title_str() == s
    }

    /// Set the title from a string
    pub fn set_title_str(&mut self, s: &str) {
        let len = s.len().min(self.title.len());
        self.title[..len].copy_from_slice(s.as_bytes());
        self.title_len = len;
    }
}

// ─── Global Window State ───────────────────────────────────────────────

use crate::sync::spinlock::Spinlock;

static WINDOWS: Spinlock<[Window; MAX_WINDOWS]> = Spinlock::new([Window::ZERO; MAX_WINDOWS]);
static WIN_COUNT: Spinlock<usize> = Spinlock::new(0);
static NEXT_WIN_ID: Spinlock<u32> = Spinlock::new(1);
static FOCUSED_ID: Spinlock<u32> = Spinlock::new(0);

/// The last title-bar press as `(window id, uptime ms)`, for double clicks.
static LAST_TITLE_CLICK: Spinlock<(u32, u64)> = Spinlock::new((0, 0));
/// Two title-bar presses this close together (ms) maximize the window.
const DOUBLE_CLICK_MS: u64 = 400;

/// Drag-to-edge snap: when a drag ends with the window at a screen edge,
/// snap it to that half (Windows-style).
static SNAP_PREVIEW: Spinlock<Option<(u32, u32, u32, u32)>> = Spinlock::new(None);

/// Drag state for window moving
static DRAG_WIN_ID: Spinlock<u32> = Spinlock::new(0);
static DRAG_START_CURSOR_X: Spinlock<i32> = Spinlock::new(0);
static DRAG_START_CURSOR_Y: Spinlock<i32> = Spinlock::new(0);
static DRAG_WIN_START_X: Spinlock<u32> = Spinlock::new(0);
static DRAG_WIN_START_Y: Spinlock<u32> = Spinlock::new(0);
static DRAGGING: Spinlock<bool> = Spinlock::new(false);
/// Title-bar press is captured (DRAGGING) but the window only starts moving
/// once the pointer has travelled DRAG_THRESHOLD_PX; until then it's a click.
static DRAG_ARMED: Spinlock<bool> = Spinlock::new(false);

/// Resize state
static RESIZE_WIN_ID: Spinlock<u32> = Spinlock::new(0);
static RESIZE_START_CURSOR_X: Spinlock<i32> = Spinlock::new(0);
static RESIZE_START_CURSOR_Y: Spinlock<i32> = Spinlock::new(0);
static RESIZE_START_X: Spinlock<u32> = Spinlock::new(0);
static RESIZE_START_Y: Spinlock<u32> = Spinlock::new(0);
static RESIZE_START_W: Spinlock<u32> = Spinlock::new(0);
static RESIZE_START_H: Spinlock<u32> = Spinlock::new(0);
static RESIZING: Spinlock<bool> = Spinlock::new(false);
/// The edge/corner being dragged while a live resize is in progress.
static RESIZE_EDGE: Spinlock<ResizeZone> = Spinlock::new(ResizeZone::Right);

/// Resize handle thickness (pixels from border edge)
const RESIZE_HANDLE: u32 = 6;

/// Minimum window width / height in pixels, enforced during resize.
const MIN_WINDOW_W: u32 = 240;
const MIN_WINDOW_H: u32 = 160;

/// Which edge or corner of a window the pointer is over during a resize.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeZone {
    /// Left edge — dragging moves the left origin, right edge stays fixed.
    Left,
    /// Right edge — dragging changes the width, left origin stays fixed.
    Right,
    /// Top edge — dragging moves the top origin, bottom edge stays fixed.
    Top,
    /// Bottom edge — dragging changes the height, top origin stays fixed.
    Bottom,
    /// Top-left corner — moves the top-left origin.
    TopLeft,
    /// Top-right corner — moves the top origin and changes the width.
    TopRight,
    /// Bottom-left corner — moves the left origin and changes the height.
    BottomLeft,
    /// Bottom-right corner — changes width and height.
    BottomRight,
}

/// Pure hit test: which resize zone (if any) contains the point (`cx`, `cy`)
/// relative to a window at (`x`, `y`) with size (`w`, `h`).
#[must_use]
pub fn resize_zone_at(cx: u32, cy: u32, x: u32, y: u32, w: u32, h: u32) -> Option<ResizeZone> {
    let on_left = cx >= x && cx < x + RESIZE_HANDLE;
    let on_right = cx >= x + w.saturating_sub(RESIZE_HANDLE) && cx < x + w;
    let on_top = cy >= y && cy < y + RESIZE_HANDLE;
    let on_bottom = cy >= y + h.saturating_sub(RESIZE_HANDLE) && cy < y + h;
    let in_window = cx >= x && cx < x + w && cy >= y && cy < y + h;

    if !in_window {
        return None;
    }

    match (on_left, on_right, on_top, on_bottom) {
        (true, false, true, false) => Some(ResizeZone::TopLeft),
        (false, true, true, false) => Some(ResizeZone::TopRight),
        (true, false, false, true) => Some(ResizeZone::BottomLeft),
        (false, true, false, true) => Some(ResizeZone::BottomRight),
        (true, false, false, false) => Some(ResizeZone::Left),
        (false, true, false, false) => Some(ResizeZone::Right),
        (false, false, true, false) => Some(ResizeZone::Top),
        (false, false, false, true) => Some(ResizeZone::Bottom),
        _ => None,
    }
}

/// Resize one axis and return its new `(origin, length)`. The edge that is
/// not dragged stays put. A window already shorter than `min` keeps its
/// length as the floor: it may grow, but is never forced to.
#[must_use]
fn resize_axis(
    (start, len): (u32, u32),
    delta: i32,
    (moves_start, moves_end): (bool, bool),
    min: u32,
    screen: u32,
) -> (u32, u32) {
    let floor = min.min(len);
    if moves_start {
        let far = start.saturating_add(len);
        let max_origin = far.saturating_sub(floor) as i32;
        let origin = (start as i32 + delta).clamp(0, max_origin) as u32;
        (origin, far - origin)
    } else if moves_end {
        let max = screen.saturating_sub(start).max(floor) as i32;
        let new_len = (len as i32 + delta).clamp(floor as i32, max) as u32;
        (start, new_len)
    } else {
        (start, len)
    }
}

#[must_use]
fn moves_left(z: ResizeZone) -> bool {
    matches!(
        z,
        ResizeZone::Left | ResizeZone::TopLeft | ResizeZone::BottomLeft
    )
}

#[must_use]
fn moves_right(z: ResizeZone) -> bool {
    matches!(
        z,
        ResizeZone::Right | ResizeZone::TopRight | ResizeZone::BottomRight
    )
}

#[must_use]
fn moves_top(z: ResizeZone) -> bool {
    matches!(
        z,
        ResizeZone::Top | ResizeZone::TopLeft | ResizeZone::TopRight
    )
}

#[must_use]
fn moves_bottom(z: ResizeZone) -> bool {
    matches!(
        z,
        ResizeZone::Bottom | ResizeZone::BottomLeft | ResizeZone::BottomRight
    )
}

/// Compute the new window geometry for a resize drag, keeping the opposite
/// edge fixed and clamping to the minimum size and the screen.
/// Returns `(x, y, w, h)`. Pure and host-testable.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn resize_zone_geometry(
    zone: ResizeZone,
    start_x: u32,
    start_y: u32,
    start_w: u32,
    start_h: u32,
    dx: i32,
    dy: i32,
    screen_w: u32,
    screen_h: u32,
) -> (u32, u32, u32, u32) {
    let (x, w) = resize_axis(
        (start_x, start_w),
        dx,
        (moves_left(zone), moves_right(zone)),
        MIN_WINDOW_W,
        screen_w,
    );
    let (y, h) = resize_axis(
        (start_y, start_h),
        dy,
        (moves_top(zone), moves_bottom(zone)),
        MIN_WINDOW_H,
        screen_h,
    );
    (x, y, w, h)
}

/// Pure pick of a drag-to-edge snap target for a pointer over a screen.
/// Within `SNAP_EDGE_PX` of the left/right edge snaps to a half; within it
/// of the top edge snaps to full. Returns `None` when no edge is near.
pub fn snap_target(pointer: (u32, u32), screen: (u32, u32)) -> Option<SnapPosition> {
    let (cx, cy) = pointer;
    let (sw, _sh) = screen;
    if cx <= SNAP_EDGE_PX {
        return Some(SnapPosition::Left);
    }
    if cx >= sw.saturating_sub(SNAP_EDGE_PX) {
        return Some(SnapPosition::Right);
    }
    if cy <= SNAP_EDGE_PX {
        return Some(SnapPosition::Full);
    }
    None
}

/// Drag-to-edge snap threshold in pixels.
const SNAP_EDGE_PX: u32 = 8;

// ─── Initialization ────────────────────────────────────────────────────

/// Initialize the window manager
pub fn init() {
    *WIN_COUNT.lock() = 0;
    *NEXT_WIN_ID.lock() = 1;
    *FOCUSED_ID.lock() = 0;
    *DRAGGING.lock() = false;
    *RESIZING.lock() = false;
    *RESIZE_START_X.lock() = 0;
    *RESIZE_START_Y.lock() = 0;
}

// ─── Window Operations ─────────────────────────────────────────────────

/// Create a new window and return its ID
pub fn create(x: u32, y: u32, w: u32, h: u32, title: &str) -> Option<u32> {
    let screen = crate::display::fb::get_info();
    let (x, y, w, h) = if !title.is_empty() && screen.width > 0 && screen.height > 0 {
        if let Some(pref) = crate::wm::window_prefs::lookup_clamped(
            title,
            screen.width,
            screen.height,
            crate::wm::window_prefs::DEFAULT_PANEL_H,
        ) {
            (pref.x.max(0) as u32, pref.y.max(0) as u32, pref.w, pref.h)
        } else {
            (x, y, w, h)
        }
    } else {
        (x, y, w, h)
    };
    let mut windows = WINDOWS.lock();
    let mut win_count = WIN_COUNT.lock();
    let mut next_win_id = NEXT_WIN_ID.lock();

    if *win_count >= MAX_WINDOWS {
        println!("[wm] Window table full");
        return None;
    }

    let id = *next_win_id;
    *next_win_id += 1;

    // Find a slot
    for i in 0..MAX_WINDOWS {
        if !windows[i].active {
            let mut win = Window::ZERO;
            win.id = id;
            win.x = x;
            win.y = y;
            win.w = w;
            win.h = h;
            win.state = WinState::Normal;
            win.active = true;
            win.set_title_str(title);
            win.client_x = x + BORDER_W;
            win.client_y = y + TITLE_BAR_H;
            win.client_w = w.saturating_sub(2 * BORDER_W);
            win.client_h = h.saturating_sub(TITLE_BAR_H + BORDER_W);

            windows[i] = win;
            *win_count += 1;

            // Register with compositor
            drop(windows);
            drop(win_count);
            drop(next_win_id);
            compositor::add_layer(id, x, y, w, h);
            animate(id, Motion::Open, Rect::EMPTY);

            // Focus the new window
            focus(id);

            println!("[wm] Created window id={} '{}'", id, title);
            return Some(id);
        }
    }
    None
}

/// Destroy a window by ID
pub fn destroy(id: u32) {
    crate::wm::scene::release_window(id);
    // Clear hit regions for this window
    crate::wm::hit_region::on_window_destroyed(id);
    crate::wm::popup_list::on_window_destroyed(id);
    // Find the window index first
    let win_idx = {
        let windows = WINDOWS.lock();
        let mut found = None;
        for i in 0..MAX_WINDOWS {
            if windows[i].active && windows[i].id == id {
                found = Some(i);
                break;
            }
        }
        found
    };

    let Some(i) = win_idx else { return };

    // Persist remembered geometry before removing the window.
    let saved_pref = {
        let windows = WINDOWS.lock();
        let win = &windows[i];
        let title_str = core::str::from_utf8(&win.title[..win.title_len]).unwrap_or("");
        if title_str.is_empty() {
            None
        } else {
            Some((
                alloc::string::String::from(title_str),
                crate::wm::window_prefs::WindowPref {
                    w: win.w,
                    h: win.h,
                    x: win.x as i32,
                    y: win.y as i32,
                    maximized: win.state == WinState::Maximized,
                },
            ))
        }
    };
    if let Some((title_str, pref)) = saved_pref {
        crate::wm::window_prefs::record_and_save(&title_str, pref);
    }

    // Remove from compositor
    compositor::remove_layer(id);

    // Clear window and update state
    let mut next_focus = None;
    {
        let mut windows = WINDOWS.lock();
        let mut win_count = WIN_COUNT.lock();
        let mut focused_id = FOCUSED_ID.lock();

        windows[i] = Window::ZERO;
        *win_count -= 1;

        if *focused_id == id {
            *focused_id = 0;
            // Find next active window to focus
            for j in 0..MAX_WINDOWS {
                if windows[j].active {
                    next_focus = Some(windows[j].id);
                    break;
                }
            }
        }
    }

    if let Some(next_id) = next_focus {
        focus(next_id);
    }

    println!("[wm] Destroyed window id={}", id);
}

/// Focus a window (bring to top, highlight title bar)
pub fn focus(id: u32) {
    crate::wm::dirty::mark();
    let mut windows = WINDOWS.lock();
    let mut focused_id = FOCUSED_ID.lock();

    // Unfocus all windows
    for i in 0..MAX_WINDOWS {
        windows[i].focused = false;
    }
    // Focus the target
    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].id == id {
            let was_minimized = windows[i].state == WinState::Minimized;
            if was_minimized {
                windows[i].state = if windows[i].is_maximized {
                    WinState::Maximized
                } else {
                    WinState::Normal
                };
            }
            windows[i].focused = true;
            *focused_id = id;
            drop(windows);
            drop(focused_id);
            if was_minimized {
                compositor::set_layer_visible(id, true);
            }
            compositor::raise_layer(id);
            if was_minimized {
                animate(id, Motion::Restore, crate::wm::panel::button_rect(id));
            }
            return;
        }
    }
}

/// Get the currently focused window ID
pub fn focused_id() -> u32 {
    *FOCUSED_ID.lock()
}

/// Move a window to a new position
pub fn move_window(id: u32, x: u32, y: u32) {
    // A move only recomposes (update_layer damages the old and new extents);
    // surfaces are position-independent, so no app has to draw again.
    let mut windows = WINDOWS.lock();

    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].id == id {
            windows[i].x = x;
            windows[i].y = y;
            windows[i].client_x = x + BORDER_W;
            windows[i].client_y = y + TITLE_BAR_H;
            let w = windows[i].w;
            let h = windows[i].h;
            drop(windows);
            compositor::update_layer(id, x, y, w, h);
            return;
        }
    }
}

/// Resize a window. Requests under the minimum size are ignored.
pub fn resize(id: u32, w: u32, h: u32) {
    if w < MIN_WINDOW_W || h < MIN_WINDOW_H {
        return;
    }
    if let Some((x, y, _, _)) = get_info(id) {
        set_geometry(id, x, y, w, h);
    }
}

/// Give a window its new rectangle in one step. The caller has already
/// decided it is acceptable.
fn set_geometry(id: u32, x: u32, y: u32, w: u32, h: u32) {
    let mut windows = WINDOWS.lock();
    let Some(win) = windows.iter_mut().find(|win| win.active && win.id == id) else {
        return;
    };
    let is_resized = (win.w, win.h) != (w, h);
    if is_resized {
        win.w = w;
        win.h = h;
        win.client_w = w.saturating_sub(2 * BORDER_W);
        win.client_h = h.saturating_sub(TITLE_BAR_H + BORDER_W);
    }
    win.x = x;
    win.y = y;
    win.client_x = x + BORDER_W;
    win.client_y = y + TITLE_BAR_H;
    drop(windows);
    // Surfaces do not depend on position: only a new size needs the apps to
    // draw again.
    compositor::update_layer(id, x, y, w, h);
    if is_resized {
        crate::wm::dirty::mark();
    }
}

/// Minimize a window
pub fn minimize(id: u32) {
    crate::wm::popup_list::on_window_destroyed(id);
    let mut windows = WINDOWS.lock();

    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].id == id {
            windows[i].state = WinState::Minimized;
            drop(windows);
            let button = crate::wm::panel::button_rect(id);
            animate(id, Motion::Minimize, button);
            compositor::set_layer_visible(id, false);
            hand_on_focus(id);
            return;
        }
    }
}

/// A window that left the screen must not keep the keyboard: focus the
/// topmost visible one, or nothing.
fn hand_on_focus(from: u32) {
    if focused_id() != from {
        return;
    }
    match compositor::visible_layers_bottom_to_top().last() {
        Some(layer) => focus(layer.id),
        None => {
            *FOCUSED_ID.lock() = 0;
            with_window_mut(from, |win| win.focused = false);
            crate::wm::dirty::mark();
        }
    }
}

/// Bring a minimised window back, focused and on top. A window that is not
/// minimised is left alone.
pub fn restore_minimized(id: u32) {
    if is_minimized(id) {
        focus(id);
    }
}

/// True when the window exists and is minimised.
pub fn is_minimized(id: u32) -> bool {
    get(id).is_some_and(|win| win.state == WinState::Minimized)
}

/// Maximise a window (fill the work area above the taskbar), or restore a
/// maximised one.
pub fn maximize(id: u32) {
    if is_maximized(id) {
        unmaximize(id);
    } else {
        snap(id, SnapPosition::Full);
    }
}

/// True when the window fills the work area.
#[must_use]
pub fn is_maximized(id: u32) -> bool {
    get(id).is_some_and(|win| win.is_maximized)
}

/// Return a maximised or snapped window to where it was.
pub fn unmaximize(id: u32) {
    let saved = with_window_mut(id, |win| {
        win.state = WinState::Normal;
        win.is_maximized = false;
        win.saved.take()
    });
    if let Some(Some(saved)) = saved {
        morph(id, saved);
    }
}

/// Super+Down: restore a maximised or snapped window, else minimise it.
pub fn restore_or_minimize(id: u32) {
    if get(id).is_some_and(|win| win.saved.is_some()) {
        unmaximize(id);
    } else {
        minimize(id);
    }
}

/// Move and resize in one step, animated from where the window was.
fn morph(id: u32, (x, y, w, h): (u32, u32, u32, u32)) {
    let Some((old_x, old_y, old_w, old_h)) = get_info(id) else {
        return;
    };
    set_geometry(id, x, y, w, h);
    animate(
        id,
        Motion::Morph,
        Rect::from_xywh(old_x, old_y, old_w, old_h),
    );
}

/// Set a window's title
pub fn set_title(id: u32, title: &str) {
    let mut windows = WINDOWS.lock();

    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].id == id {
            windows[i].set_title_str(title);
            drop(windows);
            compositor::mark_full_redraw();
            return;
        }
    }
}

/// Get a window's title (used by compositor for rendering)
/// Returns a copy of the title in a static buffer (safe for compositor rendering)
pub fn get_title(id: u32) -> &'static str {
    static mut TITLE_BUFFER: [u8; 64] = [0; 64];

    let windows = WINDOWS.lock();
    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].id == id {
            let title = windows[i].title_str();
            let len = title.len().min(63);
            unsafe {
                TITLE_BUFFER[..len].copy_from_slice(&title.as_bytes()[..len]);
                TITLE_BUFFER[len] = 0;
                return core::str::from_utf8_unchecked(&TITLE_BUFFER[..len]);
            }
        }
    }
    ""
}

// ─── Input Event Handling ──────────────────────────────────────────────

/// Handle an HID event from the USB subsystem
pub fn handle_event(evt: crate::usb::hid::HidEvent) {
    match evt {
        crate::usb::hid::HidEvent::KeyPress {
            scancode,
            extended: _,
        } => {
            handle_keypress(scancode);
        }
        crate::usb::hid::HidEvent::KeyRelease {
            scancode: _,
            extended: _,
        } => {}
        crate::usb::hid::HidEvent::MouseMove { dx, dy } => {
            handle_mouse_move(dx, dy);
        }
        crate::usb::hid::HidEvent::MouseButton {
            left,
            right,
            middle,
        } => {
            handle_mouse_button(left, right, middle);
        }
        crate::usb::hid::HidEvent::MouseWheel { .. } => {
            // Wheels are routed to the topmost window under the pointer by
            // `wm::input::pump_events` via `event_router::route_wheel`; the
            // focused-window fallback does nothing with them.
        }
    }
}

/// Hit test: the topmost visible window at (cx, cy), with its geometry.
pub(crate) fn window_at(cx: u32, cy: u32) -> Option<(u32, u32, u32, u32, u32)> {
    let id = crate::wm::hit_region::topmost_window_at(cx, cy)?;
    get_info(id).map(|(x, y, w, h)| (id, x, y, w, h))
}

/// Topmost window whose title bar contains the point (focus-follows-z).
pub fn chrome_window_at(cx: u32, cy: u32) -> Option<u32> {
    let (id, _x, y, _w, _h) = window_at(cx, cy)?;
    if is_on_title_bar(cy, y) {
        Some(id)
    } else {
        None
    }
}

/// True when any window (title bar or body) lies under the point.
pub fn is_window_at(cx: u32, cy: u32) -> bool {
    window_at(cx, cy).is_some()
}

/// The title-bar button under the point, with its window.
fn title_button_at(cx: u32, cy: u32) -> Option<(u32, Button)> {
    let (id, x, y, w, _h) = window_at(cx, cy)?;
    // The top strip belongs to resizing.
    if cy < y.saturating_add(RESIZE_HANDLE) {
        return None;
    }
    title_bar::button_at((cx, cy), x, y, w).map(|button| (id, button))
}

/// Keep the buttons' hover state up to date; apps redraw when it changes.
fn track_buttons((cx, cy): (u32, u32)) {
    let over = title_button_at(cx, cy);
    if title_bar::update(|pointer| pointer.over = over).1 {
        crate::wm::dirty::mark();
    }
}

/// Check if point is on the title bar (for dragging)
fn is_on_title_bar(cy: u32, win_y: u32) -> bool {
    cy >= win_y && cy < win_y + TITLE_BAR_H
}

/// Handle a keyboard press
fn handle_keypress(scancode: u8) {
    if crate::usb::hid::alt_held() && scancode == crate::wm::shortcuts::SC_TAB {
        cycle_focus();
        return;
    }
    // Editor: tabs / save-as / find / typing when its window is focused
    if crate::apps::editor::handle_key(scancode) {
        return;
    }
    // Image Viewer: Open File dialog / Ctrl+O when its window is focused
    if crate::apps::image_viewer::handle_key(scancode) {
        return;
    }
    let focused_id = *FOCUSED_ID.lock();
    if focused_id != 0 {
        let windows = WINDOWS.lock();
        for i in 0..MAX_WINDOWS {
            if windows[i].active && windows[i].id == focused_id {
                if windows[i].terminal_widget_id.is_some() {
                    let shift = crate::usb::hid::shift_held();
                    let ctrl = crate::usb::hid::ctrl_held();
                    let alt = crate::usb::hid::alt_held();
                    crate::apps::terminal::get_terminal()
                        .handle_special_key(scancode, shift, ctrl, alt);
                    return;
                }
                break;
            }
        }
    }
    let _ = scancode;
}

/// Handle mouse movement — process drag and resize operations
fn handle_mouse_move(_dx: i16, _dy: i16) {
    track_buttons(crate::wm::input::cursor_pos());
    let dragging = *DRAGGING.lock();
    let resizing = *RESIZING.lock();
    if dragging {
        drag_to_pointer();
    } else if resizing {
        resize_to_pointer();
    }
}

/// Move the dragged window with the pointer and update the snap preview.
fn drag_to_pointer() {
    let win_id = *DRAG_WIN_ID.lock();
    if win_id == 0 {
        return;
    }
    let (cx, cy) = crate::wm::input::cursor_pos();
    let dx = cx as i32 - *DRAG_START_CURSOR_X.lock();
    let dy = cy as i32 - *DRAG_START_CURSOR_Y.lock();
    if !arm_drag(dx, dy) {
        return;
    }
    if get(win_id).is_some_and(|win| win.saved.is_some()) {
        undock_dragged(win_id, (cx, cy));
        return;
    }
    let new_x = (*DRAG_WIN_START_X.lock() as i32 + dx).max(0) as u32;
    let new_y = (*DRAG_WIN_START_Y.lock() as i32 + dy).max(0) as u32;
    move_window(win_id, new_x, new_y);
    if let Some(fb) = compositor::fb_info() {
        let usable = fb.height.saturating_sub(panel_height());
        let preview = preview_rect((cx, cy), (fb.width, fb.height));
        set_snap_preview(preview.map(|(x, y, w, h)| (x, y, w, h.min(usable))));
    }
}

/// True once the pointer has travelled far enough for the press to be a drag.
fn arm_drag(dx: i32, dy: i32) -> bool {
    let mut armed = DRAG_ARMED.lock();
    let threshold = crate::wm::config::DRAG_THRESHOLD_PX as i32;
    *armed = *armed || dx * dx + dy * dy >= threshold * threshold;
    *armed
}

/// The rectangle previewing where a release at `pointer` would snap to: a
/// half (left/right edge) or the whole screen (top edge).
fn preview_rect(pointer: (u32, u32), screen: (u32, u32)) -> Option<(u32, u32, u32, u32)> {
    let (width, height) = screen;
    snap_target(pointer, screen).map(|target| match target {
        SnapPosition::Left => (0, 0, width / 2, height),
        SnapPosition::Right => (width / 2, 0, width / 2, height),
        _ => (0, 0, width, height),
    })
}

/// Apply the live resize for the current pointer position.
fn resize_to_pointer() {
    let win_id = *RESIZE_WIN_ID.lock();
    if win_id == 0 {
        return;
    }
    let Some(fb) = compositor::fb_info() else {
        return;
    };
    let (cx, cy) = crate::wm::input::cursor_pos();
    let (x, y, w, h) = resize_zone_geometry(
        *RESIZE_EDGE.lock(),
        *RESIZE_START_X.lock(),
        *RESIZE_START_Y.lock(),
        *RESIZE_START_W.lock(),
        *RESIZE_START_H.lock(),
        cx as i32 - *RESIZE_START_CURSOR_X.lock(),
        cy as i32 - *RESIZE_START_CURSOR_Y.lock(),
        fb.width,
        fb.height,
    );
    set_geometry(win_id, x, y, w, h);
}

/// Handle mouse button changes — proper hit testing with focus, drag, close, resize
fn handle_mouse_button(left: bool, _right: bool, _middle: bool) {
    if left {
        press_left(crate::wm::input::cursor_pos());
    } else {
        release_left();
    }
}

/// Left press on a window: title buttons, resize border, title bar, body.
fn press_left((cx, cy): (u32, u32)) {
    let Some((win_id, x, y, w, h)) = window_at(cx, cy) else {
        return;
    };
    if let Some(button) = title_button_at(cx, cy) {
        focus(win_id);
        title_bar::update(|pointer| (pointer.over, pointer.held) = (Some(button), Some(button)));
        crate::wm::dirty::mark();
        return;
    }
    // Resize border next. A title-bar drag only yields to a resize within the
    // top resize-handle strip (corners / top edge).
    if let Some(zone) = resize_zone_at(cx, cy, x, y, w, h) {
        let in_top_strip = cy < y.saturating_add(RESIZE_HANDLE);
        let is_title_drag = cy < y + TITLE_BAR_H && !in_top_strip;
        if !is_title_drag {
            start_resize(win_id, zone, (cx, cy), (x, y, w, h));
            return;
        }
    }
    if is_on_title_bar(cy, y) {
        press_title_bar(win_id, (cx, cy), (x, y));
        return;
    }
    // Click inside client area — just focus
    focus(win_id);
}

/// Act on a button that was pressed and released in place.
fn release_button() {
    track_buttons(crate::wm::input::cursor_pos());
    let (clicked, changed) = title_bar::update(title_bar::Pointer::release);
    if changed {
        crate::wm::dirty::mark();
    }
    match clicked {
        Some((id, Button::Close)) => request_close(id),
        Some((id, Button::Maximize)) => maximize(id),
        Some((id, Button::Minimize)) => minimize(id),
        None => {}
    }
}

/// Record the starting state of a live resize.
fn start_resize(
    win_id: u32,
    zone: ResizeZone,
    (cx, cy): (u32, u32),
    (x, y, w, h): (u32, u32, u32, u32),
) {
    *RESIZE_WIN_ID.lock() = win_id;
    *RESIZE_START_CURSOR_X.lock() = cx as i32;
    *RESIZE_START_CURSOR_Y.lock() = cy as i32;
    *RESIZE_START_X.lock() = x;
    *RESIZE_START_Y.lock() = y;
    *RESIZE_START_W.lock() = w;
    *RESIZE_START_H.lock() = h;
    *RESIZE_EDGE.lock() = zone;
    *RESIZING.lock() = true;
    // Resized by hand, the window is no longer maximised or snapped.
    with_window_mut(win_id, |win| {
        win.state = WinState::Normal;
        win.is_maximized = false;
        win.saved = None;
    });
    focus(win_id);
}

/// The user asked to close a window (title button, Alt+F4). The one way in,
/// so that a "may this window close?" question has one place to go. Closing
/// an EL0 app window kills its process (reap frees the stacks); kernel
/// windows are just destroyed.
pub fn request_close(win_id: u32) {
    let Some(owner_pid) = crate::wm::user_windows::owner_of_wm(win_id) else {
        crate::wm::close_guard::request(crate::wm::close_guard::Ending::Window(win_id));
        return;
    };
    // Deactivate the app's user windows now (not at reap), or the WM would
    // keep re-drawing the dead app's pixels every dirty cycle.
    crate::wm::scene::damage_window(win_id);
    crate::wm::user_windows::close_all_for_pid(owner_pid);
    crate::sched::kill(owner_pid);
    crate::wm::dirty::mark();
}

/// Title-bar press: a double click toggles maximize, else a drag is armed.
fn press_title_bar(win_id: u32, (cx, cy): (u32, u32), (x, y): (u32, u32)) {
    focus(win_id);
    if is_double_click(win_id, crate::arch::ArchTimer::uptime_ms()) {
        maximize(win_id);
        return;
    }
    *DRAG_WIN_ID.lock() = win_id;
    *DRAG_START_CURSOR_X.lock() = cx as i32;
    *DRAG_START_CURSOR_Y.lock() = cy as i32;
    *DRAG_WIN_START_X.lock() = x;
    *DRAG_WIN_START_Y.lock() = y;
    *DRAG_ARMED.lock() = false;
    *DRAGGING.lock() = true;
}

/// Record a title-bar press and report whether it completes a double click.
fn is_double_click(win_id: u32, now_ms: u64) -> bool {
    let mut last = LAST_TITLE_CLICK.lock();
    let is_double = last.0 == win_id && now_ms.saturating_sub(last.1) < DOUBLE_CLICK_MS;
    *last = if is_double { (0, 0) } else { (win_id, now_ms) };
    is_double
}

/// Left release: snap a dragged window, then end any drag or resize.
fn release_left() {
    release_button();
    let was_dragging = *DRAGGING.lock();
    let win_id = *DRAG_WIN_ID.lock();
    if was_dragging && win_id != 0 && *DRAG_ARMED.lock() {
        snap_dragged(win_id);
    }
    set_snap_preview(None);
    *DRAGGING.lock() = false;
    *DRAG_ARMED.lock() = false;
    *DRAG_WIN_ID.lock() = 0;
    *RESIZING.lock() = false;
    *RESIZE_WIN_ID.lock() = 0;
}

/// A drag released at a screen edge snaps to a half, or fills the screen.
fn snap_dragged(win_id: u32) {
    let Some(fb) = compositor::fb_info() else {
        return;
    };
    let pointer = crate::wm::input::cursor_pos();
    if let Some(position) = snap_target(pointer, (fb.width, fb.height)) {
        snap(win_id, position);
    }
}

/// Cycle focus to the next window
pub fn cycle_focus() {
    crate::wm::dirty::mark();
    let windows = WINDOWS.lock();
    let current = *FOCUSED_ID.lock();
    let mut found_current = false;
    let mut next_id: Option<u32> = None;

    // Find the window after the current one
    for i in 0..MAX_WINDOWS {
        if windows[i].active {
            if found_current && next_id.is_none() {
                next_id = Some(windows[i].id);
                break;
            }
            if windows[i].id == current {
                found_current = true;
            }
        }
    }

    // Wrap around to first window
    if next_id.is_none() {
        for i in 0..MAX_WINDOWS {
            if windows[i].active {
                next_id = Some(windows[i].id);
                break;
            }
        }
    }

    drop(windows);
    if let Some(id) = next_id {
        focus(id);
    }
}

// ─── Query ─────────────────────────────────────────────────────────────

/// Get the number of active windows
pub fn count() -> usize {
    *WIN_COUNT.lock()
}

/// Highest window id handed out so far (0 before any window exists).
///
/// Ids are never reused, so after a window closes the live ids no longer
/// form `1..=count()`. Loops that probe ids with [`exists`] must use this as
/// their upper bound, not [`count`], or windows opened after a close are
/// skipped.
pub fn max_id() -> u32 {
    NEXT_WIN_ID.lock().saturating_sub(1)
}

/// Check if a window exists
pub fn exists(id: u32) -> bool {
    let windows = WINDOWS.lock();
    windows.iter().any(|w| w.active && w.id == id)
}

/// Get window info by ID
pub fn get_info(id: u32) -> Option<(u32, u32, u32, u32)> {
    let windows = WINDOWS.lock();
    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].id == id {
            return Some((windows[i].x, windows[i].y, windows[i].w, windows[i].h));
        }
    }
    None
}

/// Current drag-to-edge snap preview rectangle, if any — (x, y, w, h).
/// Read by the compositor to draw the translucent preview while dragging.
pub fn snap_preview() -> Option<(u32, u32, u32, u32)> {
    *SNAP_PREVIEW.lock()
}

/// Show, move or hide (`None`) the drag-to-edge preview, repainting both what
/// it covered and what it covers now.
fn set_snap_preview(next: Option<(u32, u32, u32, u32)>) {
    let mut current = SNAP_PREVIEW.lock();
    if *current == next {
        return;
    }
    for (x, y, w, h) in [*current, next].into_iter().flatten() {
        crate::wm::scene::damage(crate::wm::scene::Rect::from_xywh(x, y, w, h));
    }
    *current = next;
}

/// Whether a live window resize is in progress.
pub fn is_resizing() -> bool {
    *RESIZING.lock()
}

/// The edge/corner being resized while a live resize is in progress.
pub fn resize_zone() -> ResizeZone {
    *RESIZE_EDGE.lock()
}

/// Get window by ID (returns copy of Window struct)
pub fn get(id: u32) -> Option<Window> {
    let windows = WINDOWS.lock();
    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].id == id {
            return Some(windows[i]);
        }
    }
    None
}

/// Find window ID by exact title match
pub fn find_by_title(title: &str) -> Option<u32> {
    let windows = WINDOWS.lock();
    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].title_matches(title) {
            return Some(windows[i].id);
        }
    }
    None
}

/// Get terminal widget ID on a window
pub fn get_terminal_widget_id(id: u32) -> Option<crate::wm::widget::WidgetId> {
    let windows = WINDOWS.lock();
    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].id == id {
            return windows[i].terminal_widget_id;
        }
    }
    None
}

/// Set terminal widget ID on a window
pub fn set_terminal_widget_id(id: u32, widget_id: crate::wm::widget::WidgetId) {
    let mut windows = WINDOWS.lock();
    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].id == id {
            windows[i].terminal_widget_id = Some(widget_id);
            return;
        }
    }
}

/// Execute a closure with mutable access to a window by ID.
/// Returns true if the window was found and the closure was executed.
pub fn with_window_mut<F, R>(id: u32, f: F) -> Option<R>
where
    F: FnOnce(&mut Window) -> R,
{
    let mut windows = WINDOWS.lock();
    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].id == id {
            return Some(f(&mut windows[i]));
        }
    }
    None
}

// ─── Window Snapping ────────────────────────────────────────────────────

/// Snap position for window snapping
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapPosition {
    Left,
    Right,
    Top,
    Bottom,
    Full,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Center,
}

/// Get the panel height to avoid covering windows under the panel
fn panel_height() -> u32 {
    crate::wm::panel::panel_height()
}

/// Snap a window to a position on screen
pub fn snap(id: u32, position: SnapPosition) {
    let fb = match compositor::fb_info() {
        Some(fb) => fb,
        None => return,
    };
    let screen = (fb.width, fb.height.saturating_sub(panel_height()));
    let is_full = position == SnapPosition::Full;
    with_window_mut(id, |win| {
        win.saved = win.saved.or(Some((win.x, win.y, win.w, win.h)));
        win.is_maximized = is_full;
        win.state = if is_full {
            WinState::Maximized
        } else {
            WinState::Normal
        };
    });
    morph(id, snap_rect(position, screen));
    println!("[wm] Snapped window {} to {:?}", id, position);
}

/// The rectangle of a snap position on a work area of `screen` pixels.
fn snap_rect(position: SnapPosition, (screen_w, screen_h): (u32, u32)) -> (u32, u32, u32, u32) {
    let (half_w, half_h) = (screen_w / 2, screen_h / 2);
    match position {
        SnapPosition::Left => (0, 0, half_w, screen_h),
        SnapPosition::Right => (half_w, 0, half_w, screen_h),
        SnapPosition::Top => (0, 0, screen_w, half_h),
        SnapPosition::Bottom => (0, half_h, screen_w, half_h),
        SnapPosition::Full => (0, 0, screen_w, screen_h),
        SnapPosition::TopLeft => (0, 0, half_w, half_h),
        SnapPosition::TopRight => (half_w, 0, half_w, half_h),
        SnapPosition::BottomLeft => (0, half_h, half_w, half_h),
        SnapPosition::BottomRight => (half_w, half_h, half_w, half_h),
        SnapPosition::Center => {
            let win_w = 640u32.min(screen_w.saturating_sub(20));
            let win_h = 480u32.min(screen_h.saturating_sub(20));
            let x = (screen_w.saturating_sub(win_w)) / 2;
            (x, (screen_h.saturating_sub(win_h)) / 2, win_w, win_h)
        }
    }
}

/// Where a window of size `saved` goes when a maximised or snapped one at
/// `docked` is dragged: under the pointer, which keeps its relative place
/// along the title bar.
fn under_pointer(
    (px, py): (u32, u32),
    docked: (u32, u32, u32, u32),
    saved: (u32, u32),
) -> (u32, u32) {
    let along = u64::from(px.saturating_sub(docked.0)) * u64::from(saved.0);
    let along = (along / u64::from(docked.2.max(1))) as u32;
    let down = py.saturating_sub(docked.1).min(TITLE_BAR_H - 1);
    (px.saturating_sub(along), py.saturating_sub(down))
}

/// The first movement of a dragged maximised or snapped window: give it its
/// old size back and carry on dragging that.
fn undock_dragged(id: u32, pointer: (u32, u32)) {
    let Some(win) = get(id) else {
        return;
    };
    let Some((_, _, w, h)) = win.saved else {
        return;
    };
    let (x, y) = under_pointer(pointer, (win.x, win.y, win.w, win.h), (w, h));
    with_window_mut(id, |win| {
        win.state = WinState::Normal;
        win.is_maximized = false;
        win.saved = None;
    });
    set_geometry(id, x, y, w, h);
    *DRAG_WIN_START_X.lock() = x;
    *DRAG_WIN_START_Y.lock() = y;
    *DRAG_START_CURSOR_X.lock() = pointer.0 as i32;
    *DRAG_START_CURSOR_Y.lock() = pointer.1 as i32;
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn max_id_covers_windows_created_after_an_earlier_one_closed() {
        let _guard = crate::test_support::serial_guard();
        let first = create(0, 0, 0, 0, "regression-first").expect("window table has room");
        let second = create(0, 0, 0, 0, "regression-second").expect("window table has room");
        destroy(first);
        let third = create(0, 0, 0, 0, "regression-third").expect("window table has room");

        // Ids are never reused, so a live window can have an id above the
        // live-window count; id-probing loops must still reach it.
        assert!(third > second);
        assert!(max_id() >= third);
        assert!((1..=max_id()).any(|id| id == third && exists(id)));

        destroy(second);
        destroy(third);
    }

    #[test]
    fn resize_zone_detects_all_eight_zones() {
        let _guard = crate::test_support::serial_guard();
        let (x, y, w, h) = (100, 100, 400, 300);
        // Centre of the window → no resize zone
        assert_eq!(resize_zone_at(300, 250, x, y, w, h), None);
        // Edges
        assert_eq!(
            resize_zone_at(x + 2, y + 150, x, y, w, h),
            Some(ResizeZone::Left)
        );
        assert_eq!(
            resize_zone_at(x + w - 2, y + 150, x, y, w, h),
            Some(ResizeZone::Right)
        );
        assert_eq!(
            resize_zone_at(x + 200, y + 2, x, y, w, h),
            Some(ResizeZone::Top)
        );
        assert_eq!(
            resize_zone_at(x + 200, y + h - 2, x, y, w, h),
            Some(ResizeZone::Bottom)
        );
        // Corners
        assert_eq!(
            resize_zone_at(x + 2, y + 2, x, y, w, h),
            Some(ResizeZone::TopLeft)
        );
        assert_eq!(
            resize_zone_at(x + w - 2, y + 2, x, y, w, h),
            Some(ResizeZone::TopRight)
        );
        assert_eq!(
            resize_zone_at(x + 2, y + h - 2, x, y, w, h),
            Some(ResizeZone::BottomLeft)
        );
        assert_eq!(
            resize_zone_at(x + w - 2, y + h - 2, x, y, w, h),
            Some(ResizeZone::BottomRight)
        );
    }

    #[test]
    fn resize_from_left_edge_keeps_right_edge_fixed() {
        let _guard = crate::test_support::serial_guard();
        let (x, y, w, h) = (300, 200, 400, 300);
        let right_edge = x + w;
        // Drag the left edge 120 px left.
        let (nx, ny, nw, nh) =
            resize_zone_geometry(ResizeZone::Left, x, y, w, h, -120, 0, 1280, 720);
        assert_eq!(ny, y);
        assert_eq!(nh, h);
        assert_eq!(nx, x - 120);
        assert_eq!(nx.saturating_add(nw), right_edge); // right edge stays put
    }

    #[test]
    fn resize_from_top_edge_keeps_bottom_edge_fixed() {
        let _guard = crate::test_support::serial_guard();
        let (x, y, w, h) = (300, 200, 400, 300);
        let bottom_edge = y + h;
        // Drag the top edge 80 px up.
        let (nx, ny, nw, nh) = resize_zone_geometry(ResizeZone::Top, x, y, w, h, 0, -80, 1280, 720);
        assert_eq!(nx, x);
        assert_eq!(nw, w);
        assert_eq!(ny, y - 80);
        assert_eq!(ny.saturating_add(nh), bottom_edge); // bottom edge stays put
    }

    #[test]
    fn resize_clamps_to_min_size() {
        let _guard = crate::test_support::serial_guard();
        // Right edge dragged far left: width clamps to MIN_WINDOW_W, origin fixed
        let (nx, ny, nw, nh) =
            resize_zone_geometry(ResizeZone::Right, 100, 200, 300, 300, -500, 0, 1280, 720);
        assert_eq!((nx, ny, nh), (100, 200, 300));
        assert_eq!(nw, MIN_WINDOW_W);
        // Left edge: width never shrinks below MIN_WINDOW_W (right edge fixed),
        // origin never goes past the screen's left edge
        let (nx, _ny, nw, _nh) =
            resize_zone_geometry(ResizeZone::Left, 100, 200, 300, 300, -1000, 0, 1280, 720);
        assert!(nw >= MIN_WINDOW_W);
        assert_eq!(nx.saturating_add(nw), 100 + 300);
    }

    #[test]
    fn a_window_under_the_minimum_resizes_without_moving() {
        const SMALL: (u32, u32, u32, u32) = (500, 300, 108, 114);
        let drag = |zone, dx, dy| {
            let (x, y, w, h) = SMALL;
            resize_zone_geometry(zone, x, y, w, h, dx, dy, 1280, 720)
        };
        // It cannot shrink, so these drags change nothing.
        assert_eq!(drag(ResizeZone::Top, 0, 40), SMALL);
        assert_eq!(drag(ResizeZone::Left, 40, 0), SMALL);
        // Growing keeps the opposite edge and leaves the other axis alone.
        assert_eq!(drag(ResizeZone::Top, 0, -40), (500, 260, 108, 154));
        assert_eq!(drag(ResizeZone::Left, -50, 0), (450, 300, 158, 114));
        assert_eq!(drag(ResizeZone::Right, 100, 0), (500, 300, 208, 114));
        assert_eq!(drag(ResizeZone::BottomRight, 10, 10), (500, 300, 118, 124));
    }

    #[test]
    fn cursor_hotspot_offsets_glyph_origin() {
        let _guard = crate::test_support::serial_guard();
        crate::wm::cursor::set_cursor_shape(crate::wm::cursor::CursorShape::Arrow);
        // Arrow hotspot (1,1): origin = pointer − hotspot
        assert_eq!(crate::wm::cursor::cursor_origin(10, 10), (9, 9));
        // Pointer at (0,0): origin clamps to (0,0), still shows part of glyph
        assert_eq!(crate::wm::cursor::cursor_origin(0, 0), (0, 0));
        // I-beam hotspot (7,8)
        crate::wm::cursor::set_cursor_shape(crate::wm::cursor::CursorShape::IBeam);
        assert_eq!(crate::wm::cursor::cursor_origin(10, 10), (3, 2));
    }

    #[test]
    fn snap_target_for_edge_drag() {
        let _guard = crate::test_support::serial_guard();
        let screen = (1280, 720);
        assert_eq!(snap_target((5, 360), screen), Some(SnapPosition::Left));
        assert_eq!(snap_target((1275, 360), screen), Some(SnapPosition::Right));
        assert_eq!(snap_target((640, 5), screen), Some(SnapPosition::Full));
        assert_eq!(snap_target((640, 360), screen), None);
        // Exactly at the threshold still counts
        assert_eq!(
            snap_target((SNAP_EDGE_PX, 360), screen),
            Some(SnapPosition::Left)
        );
    }

    #[test]
    fn a_dragged_maximised_window_stays_under_the_pointer() {
        let docked = (0, 0, 1920, 1040);
        let (x, y) = under_pointer((960, 14), docked, (600, 400));
        assert_eq!((x, y), (660, 0));
        for px in [0, 3, 1000, 1919] {
            let (x, y) = under_pointer((px, 40), docked, (600, 400));
            assert!(x <= px && px < x + 600, "{px}: {x}");
            assert!(y <= 40 && 40 < y + TITLE_BAR_H);
        }
    }

    #[test]
    fn minimising_hands_the_focus_to_the_window_below() {
        let _guard = crate::test_support::serial_guard();
        compositor::init();
        let below = create(0, 0, 300, 200, "below").expect("room");
        let above = create(10, 10, 300, 200, "above").expect("room");
        minimize(above);
        assert_eq!(focused_id(), below);
        minimize(below);
        assert_eq!(focused_id(), 0);
        focus(above);
        assert!(!is_minimized(above));
        destroy(below);
        destroy(above);
    }
}
