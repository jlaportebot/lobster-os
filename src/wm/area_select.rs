//! Interactive rubber-band area selection for `Super+Shift+S` screenshots.

use crate::sync::spinlock::Spinlock;

/// Normalized screen rectangle `(x, y, width, height)`.
pub type Rect = (u32, u32, u32, u32);

/// Pure state machine for area-selection drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AreaSelectState {
    #[default]
    Idle,
    /// Waiting for mouse press after `Super+Shift+S`.
    Armed,
    /// Dragging from `(start_x, start_y)` to `(cur_x, cur_y)`.
    Dragging {
        start_x: u32,
        start_y: u32,
        cur_x: u32,
        cur_y: u32,
    },
}

impl AreaSelectState {
    /// Enter armed mode.
    pub fn arm(&mut self) {
        *self = Self::Armed;
    }

    /// Cancel selection and return to idle.
    pub fn cancel(&mut self) {
        *self = Self::Idle;
    }

    /// Whether area selection currently owns pointer input.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    /// Handle pointer press at `(x, y)`. Returns true if consumed.
    pub fn on_press(&mut self, x: u32, y: u32) -> bool {
        if *self != Self::Armed {
            return false;
        }
        *self = Self::Dragging {
            start_x: x,
            start_y: y,
            cur_x: x,
            cur_y: y,
        };
        true
    }

    /// Handle pointer move to `(x, y)`. Returns true if consumed.
    pub fn on_move(&mut self, x: u32, y: u32) -> bool {
        match self {
            Self::Dragging { cur_x, cur_y, .. } => {
                *cur_x = x;
                *cur_y = y;
                true
            }
            Self::Armed => true,
            Self::Idle => false,
        }
    }

    /// Handle pointer release at `(x, y)`. Returns `Some(rect)` if a non-empty area was selected.
    pub fn on_release(&mut self, x: u32, y: u32) -> Option<Rect> {
        let Self::Dragging {
            start_x, start_y, ..
        } = *self
        else {
            return None;
        };
        *self = Self::Idle;
        let rx = start_x.min(x);
        let ry = start_y.min(y);
        let rw = start_x.abs_diff(x);
        let rh = start_y.abs_diff(y);
        (rw > 0 && rh > 0).then_some((rx, ry, rw, rh))
    }

    /// Return the current rubber-band rectangle while dragging.
    #[must_use]
    pub fn current_rect(&self) -> Option<Rect> {
        match *self {
            Self::Dragging {
                start_x,
                start_y,
                cur_x,
                cur_y,
            } => Some((
                start_x.min(cur_x),
                start_y.min(cur_y),
                start_x.abs_diff(cur_x),
                start_y.abs_diff(cur_y),
            )),
            _ => None,
        }
    }
}

static STATE: Spinlock<AreaSelectState> = Spinlock::new(AreaSelectState::Idle);

/// Begin interactive area selection for `Super+Shift+S`.
pub fn begin() {
    STATE.lock().arm();
}

/// Cancel an active area selection (e.g. on Escape).
pub fn cancel() -> bool {
    let mut s = STATE.lock();
    if !s.is_active() {
        return false;
    }
    s.cancel();
    true
}

/// Whether area selection is active.
#[must_use]
pub fn is_active() -> bool {
    STATE.lock().is_active()
}

/// Handle mouse press during area selection.
pub fn on_press(x: u32, y: u32) -> bool {
    STATE.lock().on_press(x, y)
}

/// Handle mouse move during area selection.
pub fn on_move(x: u32, y: u32) -> bool {
    STATE.lock().on_move(x, y)
}

/// Handle mouse release during area selection.
pub fn on_release(x: u32, y: u32) -> Option<Rect> {
    STATE.lock().on_release(x, y)
}

/// Current rubber-band rectangle for overlay rendering.
#[must_use]
pub fn current_rect() -> Option<Rect> {
    STATE.lock().current_rect()
}

/// Alpha for the subtle translucent fill inside the rubber-band box.
const SELECTION_FILL_ALPHA: u8 = 48;

/// Draw the rubber-band selection outline over the desktop when dragging.
pub fn draw(target: &crate::display::fb::FramebufferInfo) {
    let Some((x, y, w, h)) = current_rect() else {
        return;
    };
    if w == 0 || h == 0 {
        return;
    }
    let accent = crate::wm::theme::accent_color();
    crate::display::graphics::blend_rect(target, x, y, w, h, accent, SELECTION_FILL_ALPHA);
    crate::display::graphics::draw_rect_outline(target, x, y, w, h, accent);
    if w > 2 && h > 2 {
        crate::display::graphics::draw_rect_outline(target, x + 1, y + 1, w - 2, h - 2, accent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arm_drag_release_normalizes_rect() {
        let mut s = AreaSelectState::default();
        assert!(!s.is_active());
        s.arm();
        assert!(s.is_active());
        assert!(s.on_press(100, 80));
        assert!(s.on_move(40, 20));
        assert_eq!(s.current_rect(), Some((40, 20, 60, 60)));
        assert_eq!(s.on_release(40, 20), Some((40, 20, 60, 60)));
        assert!(!s.is_active());
    }

    #[test]
    fn cancel_returns_idle_without_rect() {
        let mut s = AreaSelectState::default();
        s.arm();
        s.on_press(10, 10);
        s.cancel();
        assert!(!s.is_active());
        assert_eq!(s.current_rect(), None);
        assert_eq!(s.on_release(50, 50), None);
    }

    #[test]
    fn zero_size_click_produces_no_screenshot() {
        let mut s = AreaSelectState::default();
        s.arm();
        s.on_press(25, 25);
        assert_eq!(s.on_release(25, 25), None);
        assert!(!s.is_active());
    }
}
