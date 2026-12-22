//! Window management — create, destroy, move, resize, focus windows
//!
//! Each window has an ID, position, size, title, and content buffer.
//! The window manager tracks focus, stacking order, and routes input
//! events to the correct window.

use crate::println;
use crate::wm::compositor;

/// Maximum number of windows
const MAX_WINDOWS: usize = 32;

/// Title bar height in pixels
const TITLE_BAR_H: u32 = 24;

/// Window border width in pixels
const BORDER_W: u32 = 2;

/// Close button size
const CLOSE_BTN_SIZE: u32 = 14;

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

/// Wrapper for raw pointer that implements Send (content buffer is only accessed with lock held)
pub struct ContentPtr(*mut u32);
unsafe impl Send for ContentPtr {}
unsafe impl Sync for ContentPtr {}

impl ContentPtr {
    /// Get the raw pointer
    pub fn as_ptr(&self) -> *mut u32 {
        self.0
    }
}

impl Clone for ContentPtr {
    fn clone(&self) -> Self {
        ContentPtr(self.0)
    }
}
impl Copy for ContentPtr {}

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
    /// Content buffer (pixel data for the client area)
    pub content: ContentPtr,
    pub content_size: usize,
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
        content: ContentPtr(core::ptr::null_mut()),
        content_size: 0,
        terminal_widget_id: None,
    };

    /// Get the content pointer as *mut u32
    pub fn content_ptr(&self) -> *mut u32 {
        self.content.0
    }

    /// Set the content pointer
    pub fn set_content_ptr(&mut self, ptr: *mut u32) {
        self.content = ContentPtr(ptr);
    }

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

/// Double-click tracking for title-bar maximize
static mut LAST_TITLE_CLICK_MS: u64 = 0;
static mut LAST_TITLE_CLICK_WIN: u32 = 0;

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

/// Close button area: top-right, 14x14, 4px margin
const CLOSE_BTN_OFFSET_X: u32 = CLOSE_BTN_SIZE + 6;
const CLOSE_BTN_Y: u32 = 5;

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

            // Allocate content buffer for client area
            // On QEMU, skip content buffer allocation to avoid O(n²) heap expansion.
            // Apps will render directly to framebuffer via their render methods in wm::tick().
            let content_pixels = (win.client_w * win.client_h) as usize;
            win.content_size = content_pixels * 4;
            let content_ptr = if content_pixels > 0 {
                #[cfg(not(feature = "qemu_raspi5b"))]
                {
                    let layout =
                        core::alloc::Layout::from_size_align(win.content_size, 16).unwrap();
                    let ptr = unsafe { crate::memory::heap::heap_alloc(layout) };
                    if !ptr.is_null() {
                        unsafe { core::ptr::write_bytes(ptr, 0, win.content_size) };
                        ptr as *mut u32
                    } else {
                        core::ptr::null_mut()
                    }
                }
                #[cfg(feature = "qemu_raspi5b")]
                {
                    // No content buffer - apps render directly
                    core::ptr::null_mut()
                }
            } else {
                core::ptr::null_mut()
            };
            win.set_content_ptr(content_ptr);

            // Save these before move
            let layer_content_ptr = win.content_ptr();
            let layer_content_size = win.content_size;

            windows[i] = win;
            *win_count += 1;

            // Register with compositor
            drop(windows);
            drop(win_count);
            drop(next_win_id);
            compositor::add_layer(id, x, y, w, h, id, layer_content_ptr, layer_content_size);

            // Focus the new window
            focus(id);

            // Open animation
            crate::wm::window_frame::mark_start();
            crate::wm::window_frame::start(crate::wm::window_frame::Anim::Open, id);

            println!("[wm] Created window id={} '{}'", id, title);
            return Some(id);
        }
    }
    None
}

/// Destroy a window by ID
pub fn destroy(id: u32) {
    #[cfg(feature = "qemu_raspi5b")]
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

    // Free content buffer
    {
        let windows = WINDOWS.lock();
        let content_ptr = windows[i].content_ptr();
        if !content_ptr.is_null() && windows[i].content_size > 0 {
            let layout = core::alloc::Layout::from_size_align(windows[i].content_size, 16).unwrap();
            unsafe { crate::memory::heap::heap_free(content_ptr as *mut u8, layout) };
        }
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
                windows[i].state = WinState::Normal;
            }
            windows[i].focused = true;
            *focused_id = id;
            drop(windows);
            drop(focused_id);
            if was_minimized {
                compositor::set_layer_visible(id, true);
            }
            compositor::raise_layer(id);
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
    // With the scene compositor a move only recomposes (update_layer damages
    // the old and new extents); surfaces are position-independent.
    #[cfg(not(feature = "qemu_raspi5b"))]
    crate::wm::dirty::mark();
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
        free_content(win);
        win.w = w;
        win.h = h;
        win.client_w = w.saturating_sub(2 * BORDER_W);
        win.client_h = h.saturating_sub(TITLE_BAR_H + BORDER_W);
        alloc_content(win);
    }
    win.x = x;
    win.y = y;
    win.client_x = x + BORDER_W;
    win.client_y = y + TITLE_BAR_H;
    drop(windows);
    // A move only recomposes on the scene path; surfaces do not depend on
    // position, so only a new size needs the apps to draw again.
    #[cfg(not(feature = "qemu_raspi5b"))]
    crate::wm::dirty::mark();
    compositor::update_layer(id, x, y, w, h);
    if is_resized {
        crate::wm::dirty::mark();
    }
}

/// Free a window's content buffer; it no longer fits after a resize.
fn free_content(win: &mut Window) {
    let old_ptr = win.content_ptr();
    if old_ptr.is_null() || win.content_size == 0 {
        return;
    }
    let Ok(layout) = core::alloc::Layout::from_size_align(win.content_size, 16) else {
        return;
    };
    // SAFETY: the pointer came from the kernel heap with this size and
    // alignment, and is cleared below so it cannot be freed or read again.
    unsafe { crate::memory::heap::heap_free(old_ptr as *mut u8, layout) };
    win.set_content_ptr(core::ptr::null_mut());
}

/// Allocate a zeroed content buffer for a window's current client size. A
/// window the heap cannot serve is left without one.
fn alloc_content(win: &mut Window) {
    let content_pixels = (win.client_w * win.client_h) as usize;
    win.content_size = content_pixels * 4;
    if content_pixels == 0 {
        return;
    }
    let Ok(layout) = core::alloc::Layout::from_size_align(win.content_size, 16) else {
        return;
    };
    // SAFETY: the layout has a non-zero size.
    let ptr = unsafe { crate::memory::heap::heap_alloc(layout) };
    if ptr.is_null() {
        return;
    }
    // SAFETY: `ptr` is a fresh allocation of exactly `content_size` bytes.
    unsafe { core::ptr::write_bytes(ptr, 0, win.content_size) };
    win.set_content_ptr(ptr as *mut u32);
}

/// Minimize a window
pub fn minimize(id: u32) {
    crate::wm::popup_list::on_window_destroyed(id);
    let mut windows = WINDOWS.lock();

    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].id == id {
            windows[i].state = WinState::Minimized;
            drop(windows);
            compositor::set_layer_visible(id, false);
            return;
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

/// Maximize a window (fill the work area above the taskbar)
pub fn maximize(id: u32) {
    let fb = match compositor::fb_info() {
        Some(fb) => fb,
        None => return,
    };

    let mut windows = WINDOWS.lock();

    for i in 0..MAX_WINDOWS {
        if windows[i].active && windows[i].id == id {
            if windows[i].state == WinState::Maximized {
                // Restore
                windows[i].state = WinState::Normal;
                drop(windows);
                compositor::set_layer_visible(id, true);
            } else {
                windows[i].state = WinState::Maximized;
                drop(windows);
                resize(id, fb.width, fb.height.saturating_sub(panel_height()));
                move_window(id, 0, 0);
            }
            return;
        }
    }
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

/// Hit test: find the topmost window at cursor position (cx, cy)
pub(crate) fn window_at(cx: u32, cy: u32) -> Option<(u32, u32, u32, u32, u32)> {
    // Returns (id, x, y, w, h) of topmost non-minimized window containing point
    let windows = WINDOWS.lock();
    let mut best: Option<(u32, u32, u32, u32, u32)> = None;
    let mut best_id = 0u32;

    // Iterate in reverse to find topmost (last drawn = top)
    for i in 0..MAX_WINDOWS {
        if !windows[i].active || windows[i].state == WinState::Minimized {
            continue;
        }
        let win = &windows[i];
        if cx >= win.x && cx < win.x + win.w && cy >= win.y && cy < win.y + win.h {
            // Track the highest z-order window (later windows are on top)
            best = Some((win.id, win.x, win.y, win.w, win.h));
            best_id = win.id;
        }
    }
    let _ = best_id;
    best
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

/// Check if point is on the close button of a window
fn is_on_close_button(cx: u32, cy: u32, win_x: u32, win_y: u32, win_w: u32) -> bool {
    let btn_x = win_x + win_w - CLOSE_BTN_OFFSET_X;
    let btn_y = win_y + CLOSE_BTN_Y;
    cx >= btn_x && cx < btn_x + CLOSE_BTN_SIZE && cy >= btn_y && cy < btn_y + CLOSE_BTN_SIZE
}

/// Check if point is on the maximize button (green, left of close)
fn is_on_maximize_button(cx: u32, cy: u32, win_x: u32, win_y: u32, win_w: u32) -> bool {
    let btn_x = win_x + win_w - CLOSE_BTN_OFFSET_X - 20;
    let btn_y = win_y + CLOSE_BTN_Y;
    cx >= btn_x && cx < btn_x + CLOSE_BTN_SIZE && cy >= btn_y && cy < btn_y + CLOSE_BTN_SIZE
}

/// Check if point is on the minimize button (yellow, left of maximize)
fn is_on_minimize_button(cx: u32, cy: u32, win_x: u32, win_y: u32, win_w: u32) -> bool {
    let btn_x = win_x + win_w - CLOSE_BTN_OFFSET_X - 40;
    let btn_y = win_y + CLOSE_BTN_Y;
    cx >= btn_x && cx < btn_x + CLOSE_BTN_SIZE && cy >= btn_y && cy < btn_y + CLOSE_BTN_SIZE
}

/// Check if point is on the title bar (for dragging)
fn is_on_title_bar(cy: u32, win_y: u32) -> bool {
    cy >= win_y && cy < win_y + TITLE_BAR_H
}

/// Check if point is on a resize edge
/// Returns: Some(edge) where 0=right, 1=bottom, 2=bottom-right corner
fn resize_edge_at(cx: u32, cy: u32, x: u32, y: u32, w: u32, h: u32) -> Option<u8> {
    let on_right = cx >= x + w - RESIZE_HANDLE && cx < x + w;
    let on_bottom = cy >= y + h - RESIZE_HANDLE && cy < y + h;
    let in_window = cx >= x && cx < x + w && cy >= y && cy < y + h;

    if !in_window {
        return None;
    }

    if on_right && on_bottom {
        return Some(2); // corner
    }
    if on_right {
        return Some(0); // right edge
    }
    if on_bottom {
        return Some(1); // bottom edge
    }
    None
}

/// Handle a keyboard press
fn handle_keypress(scancode: u8) {
    if crate::usb::hid::alt_held() && scancode == crate::wm::shortcuts::SC_TAB {
        cycle_focus();
        return;
    }
    // Editor: tabs / save-as / find / typing when its window is focused
    #[cfg(feature = "qemu_raspi5b")]
    if crate::apps::editor::handle_key(scancode) {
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
fn handle_mouse_move(dx: i16, dy: i16) {
    let dragging = *DRAGGING.lock();
    let resizing = *RESIZING.lock();

    if dragging {
        let drag_win_id = *DRAG_WIN_ID.lock();
        if drag_win_id != 0 {
            let (cx, cy) = crate::wm::input::cursor_pos();
            let start_cx = *DRAG_START_CURSOR_X.lock();
            let start_cy = *DRAG_START_CURSOR_Y.lock();
            let win_start_x = *DRAG_WIN_START_X.lock();
            let win_start_y = *DRAG_WIN_START_Y.lock();

            let mut armed = DRAG_ARMED.lock();
            if !*armed {
                let ddx = cx as i32 - start_cx;
                let ddy = cy as i32 - start_cy;
                let t = crate::wm::config::DRAG_THRESHOLD_PX as i32;
                if ddx * ddx + ddy * ddy < t * t {
                    return;
                }
                *armed = true;
            }
            drop(armed);

            let new_x = (win_start_x as i32 + cx as i32 - start_cx).max(0) as u32;
            let new_y = (win_start_y as i32 + cy as i32 - start_cy).max(0) as u32;
            move_window(drag_win_id, new_x, new_y);

            // Drag-to-edge snap preview: translucent rect of the target half
            // (left/right) or full screen (top edge), shown while the pointer
            // is within SNAP_EDGE_PX of an edge; cleared when it moves away.
            if let Some(fb) = compositor::fb_info() {
                let (cx, cy) = crate::wm::input::cursor_pos();
                let preview =
                    snap_target((cx, cy), (fb.width, fb.height)).map(|target| match target {
                        SnapPosition::Left => (0, 0, fb.width / 2, fb.height),
                        SnapPosition::Right => (fb.width / 2, 0, fb.width / 2, fb.height),
                        SnapPosition::Full => (0, 0, fb.width, fb.height),
                        _ => (0, 0, fb.width, fb.height),
                    });
                set_snap_preview(preview);
            }
        }
        return;
    }

    if resizing {
        let resize_id = *RESIZE_WIN_ID.lock();
        if resize_id != 0 {
            let (cx, cy) = crate::wm::input::cursor_pos();
            let start_cx = *RESIZE_START_CURSOR_X.lock();
            let start_cy = *RESIZE_START_CURSOR_Y.lock();
            let start_x = *RESIZE_START_X.lock();
            let start_y = *RESIZE_START_Y.lock();
            let start_w = *RESIZE_START_W.lock();
            let start_h = *RESIZE_START_H.lock();
            let zone = *RESIZE_EDGE.lock();

            let dx_total = cx as i32 - start_cx;
            let dy_total = cy as i32 - start_cy;

            let fb = match compositor::fb_info() {
                Some(fb) => fb,
                None => return,
            };
            let (new_x, new_y, new_w, new_h) = resize_zone_geometry(
                zone, start_x, start_y, start_w, start_h, dx_total, dy_total, fb.width, fb.height,
            );
            set_geometry(resize_id, new_x, new_y, new_w, new_h);
        }
        return;
    }

    let _ = (dx, dy);
}

/// Handle mouse button changes — proper hit testing with focus, drag, close, resize
fn handle_mouse_button(left: bool, _right: bool, _middle: bool) {
    if left {
        // Left button pressed — hit test and determine action
        let (cx, cy) = crate::wm::input::cursor_pos();

        if let Some((win_id, win_x, win_y, win_w, win_h)) = window_at(cx, cy) {
            // Check resize edge first (border area). A title-bar drag only
            // yields to a resize within the top resize-handle strip (corners
            // / top edge); elsewhere dragging the title bar wins.
            if let Some(zone) = resize_zone_at(cx, cy, win_x, win_y, win_w, win_h) {
                let in_top_strip = cy < win_y.saturating_add(RESIZE_HANDLE);
                let is_title_drag = cy < win_y + TITLE_BAR_H && !in_top_strip;
                if !is_title_drag {
                    // Start resizing
                    *RESIZE_WIN_ID.lock() = win_id;
                    *RESIZE_START_CURSOR_X.lock() = cx as i32;
                    *RESIZE_START_CURSOR_Y.lock() = cy as i32;
                    *RESIZE_START_X.lock() = win_x;
                    *RESIZE_START_Y.lock() = win_y;
                    *RESIZE_START_W.lock() = win_w;
                    *RESIZE_START_H.lock() = win_h;
                    *RESIZE_EDGE.lock() = zone;
                    *RESIZING.lock() = true;
                    focus(win_id);
                    return;
                }
            }

            // Check close button
            if is_on_close_button(cx, cy, win_x, win_y, win_w) {
                // S6: closing an EL0 app window kills its process (its
                // slices stop; reap frees stacks). Kernel windows just
                // destroy as before.
                if let Some(owner_pid) = crate::wm::user_windows::owner_of_wm(win_id) {
                    // S6: deactivate the app's user windows NOW (not at
                    // reap) — the WM would keep re-drawing the dead app's
                    // pixels every dirty cycle otherwise.
                    #[cfg(feature = "qemu_raspi5b")]
                    crate::wm::scene::damage_window(win_id);
                    crate::wm::user_windows::close_all_for_pid(owner_pid);
                    crate::sched::kill(owner_pid);
                    crate::wm::dirty::mark();
                    return;
                }
                destroy(win_id);
                return;
            }

            // Check maximize button
            if is_on_maximize_button(cx, cy, win_x, win_y, win_w) {
                maximize(win_id);
                return;
            }

            // Check minimize button
            if is_on_minimize_button(cx, cy, win_x, win_y, win_w) {
                minimize(win_id);
                return;
            }

            // Check title bar for dragging
            if is_on_title_bar(cy, win_y) {
                focus(win_id);

                // Double-click on title bar → toggle maximize
                unsafe {
                    let now = crate::arch::ArchTimer::uptime_ms();
                    if LAST_TITLE_CLICK_WIN == win_id
                        && now.saturating_sub(LAST_TITLE_CLICK_MS) < 400
                    {
                        // Double-click: toggle maximize, no drag start
                        LAST_TITLE_CLICK_MS = 0;
                        LAST_TITLE_CLICK_WIN = 0;
                        maximize(win_id);
                        return;
                    }
                    LAST_TITLE_CLICK_MS = now;
                    LAST_TITLE_CLICK_WIN = win_id;
                }

                *DRAG_WIN_ID.lock() = win_id;
                *DRAG_START_CURSOR_X.lock() = cx as i32;
                *DRAG_START_CURSOR_Y.lock() = cy as i32;
                *DRAG_WIN_START_X.lock() = win_x;
                *DRAG_WIN_START_Y.lock() = win_y;
                *DRAG_ARMED.lock() = false;
                *DRAGGING.lock() = true;
                return;
            }

            // Click inside client area — just focus
            focus(win_id);
        }
    } else {
        // Left button released — stop all drag/resize
        let was_dragging = *DRAGGING.lock();
        let drag_win = *DRAG_WIN_ID.lock();

        // Drag-to-edge snap: release within SNAP_EDGE_PX of an edge snaps to
        // a half (left/right) or full screen (top edge).
        if was_dragging && drag_win != 0 && *DRAG_ARMED.lock() {
            if let Some(fb) = compositor::fb_info() {
                let (cx, cy) = crate::wm::input::cursor_pos();
                if let Some(target) = snap_target((cx, cy), (fb.width, fb.height)) {
                    match target {
                        SnapPosition::Left => {
                            resize(drag_win, fb.width / 2, fb.height);
                            move_window(drag_win, 0, 0);
                        }
                        SnapPosition::Right => {
                            resize(drag_win, fb.width / 2, fb.height);
                            move_window(drag_win, fb.width / 2, 0);
                        }
                        SnapPosition::Full => maximize(drag_win),
                        _ => {}
                    }
                }
            }
        }
        set_snap_preview(None);

        *DRAGGING.lock() = false;
        *DRAG_ARMED.lock() = false;
        *DRAG_WIN_ID.lock() = 0;
        *RESIZING.lock() = false;
        *RESIZE_WIN_ID.lock() = 0;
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
    #[cfg(not(feature = "qemu_raspi5b"))]
    compositor::mark_full_redraw();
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

    let screen_w = fb.width;
    let screen_h = fb.height.saturating_sub(panel_height());

    let (x, y, w, h) = match position {
        SnapPosition::Left => (0, 0, screen_w / 2, screen_h),
        SnapPosition::Right => (screen_w / 2, 0, screen_w / 2, screen_h),
        SnapPosition::Top => (0, 0, screen_w, screen_h / 2),
        SnapPosition::Bottom => (0, screen_h / 2, screen_w, screen_h / 2),
        SnapPosition::Full => (0, 0, screen_w, screen_h),
        SnapPosition::TopLeft => (0, 0, screen_w / 2, screen_h / 2),
        SnapPosition::TopRight => (screen_w / 2, 0, screen_w / 2, screen_h / 2),
        SnapPosition::BottomLeft => (0, screen_h / 2, screen_w / 2, screen_h / 2),
        SnapPosition::BottomRight => (screen_w / 2, screen_h / 2, screen_w / 2, screen_h / 2),
        SnapPosition::Center => {
            let win_w = 640u32.min(screen_w.saturating_sub(20));
            let win_h = 480u32.min(screen_h.saturating_sub(20));
            (
                (screen_w.saturating_sub(win_w)) / 2,
                (screen_h.saturating_sub(win_h)) / 2,
                win_w,
                win_h,
            )
        }
    };

    move_window(id, x, y);
    resize(id, w, h);
    println!("[wm] Snapped window {} to {:?}", id, position);
}

/// Restore a window from snapped/maximized state to a default size
pub fn restore(id: u32) {
    let win_w = 640u32;
    let win_h = 480u32;
    let fb = match compositor::fb_info() {
        Some(fb) => fb,
        None => return,
    };
    let x = (fb.width.saturating_sub(win_w)) / 2;
    let y = (fb
        .height
        .saturating_sub(panel_height())
        .saturating_sub(win_h))
        / 2;
    move_window(id, x, y);
    resize(id, win_w, win_h);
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
        crate::wm::compositor::set_cursor_shape(crate::wm::compositor::CursorShape::Arrow);
        // Arrow hotspot (1,1): origin = pointer − hotspot
        assert_eq!(crate::wm::compositor::cursor_origin(10, 10), (9, 9));
        // Pointer at (0,0): origin clamps to (0,0), still shows part of glyph
        assert_eq!(crate::wm::compositor::cursor_origin(0, 0), (0, 0));
        // I-beam hotspot (7,8)
        crate::wm::compositor::set_cursor_shape(crate::wm::compositor::CursorShape::IBeam);
        assert_eq!(crate::wm::compositor::cursor_origin(10, 10), (3, 2));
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
}
