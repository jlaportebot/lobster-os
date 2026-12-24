//! The title bar's three buttons: where they are, what the pointer does to
//! them and how they look.

use crate::display::fb::FramebufferInfo;
use crate::display::graphics::{blend_rect, draw_line, draw_rect, draw_rect_outline};
use crate::sync::spinlock::Spinlock;
use crate::wm::scene::Rect;
use crate::wm::theme::Theme;

/// Height of the title bar, measured from the window's top edge.
pub const HEIGHT: u32 = 32;
/// Width of each button's hit area; it is as high as the title bar.
pub const BUTTON_W: u32 = 40;
/// Space between the last button and the window's right edge.
const EDGE_GAP: u32 = 2;
/// Side of the square an icon is drawn in.
const ICON: u32 = 10;
/// Offset of the second square in the restore icon.
const STACK: u32 = 2;
const HOVER_ALPHA: u8 = 36;
const PRESSED_ALPHA: u8 = 72;
const CLOSE_HOVER: u32 = 0xFFE5_484D;
const CLOSE_PRESSED: u32 = 0xFFB9_3338;
const WHITE: u32 = 0xFFFF_FFFF;

/// A title-bar button, left to right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    /// To the taskbar.
    Minimize,
    /// Maximise, or restore a maximised window.
    Maximize,
    /// Close the window.
    Close,
}

/// Every button, left to right.
pub const BUTTONS: [Button; 3] = [Button::Minimize, Button::Maximize, Button::Close];

/// The hit area of `button` on a window at `x,y` that is `w` wide.
#[must_use]
pub fn button_rect(button: Button, x: u32, y: u32, w: u32) -> Rect {
    let from_right = match button {
        Button::Close => 1,
        Button::Maximize => 2,
        Button::Minimize => 3,
    };
    let left = (x + w).saturating_sub(EDGE_GAP + from_right * BUTTON_W);
    Rect::from_xywh(left, y, BUTTON_W, HEIGHT)
}

/// The button under `px,py`, if any.
#[must_use]
pub fn button_at((px, py): (u32, u32), x: u32, y: u32, w: u32) -> Option<Button> {
    BUTTONS.into_iter().find(|&button| {
        let r = button_rect(button, x, y, w);
        px >= r.x0 && px < r.x1 && py >= r.y0 && py < r.y1
    })
}

/// Width left for the title text of a window `w` wide, from its left edge.
#[must_use]
pub const fn title_room(w: u32) -> u32 {
    w.saturating_sub(EDGE_GAP + 3 * BUTTON_W)
}

/// How a button looks at the moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// Nothing is happening.
    Idle,
    /// The pointer is over it.
    Hovered,
    /// It is held down with the pointer over it.
    Pressed,
}

/// The pointer's relation to the buttons of all windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pointer {
    /// The button under the pointer, with its window.
    pub over: Option<(u32, Button)>,
    /// The button the mouse button went down on.
    pub held: Option<(u32, Button)>,
}

impl Pointer {
    /// How `button` of window `id` is to be drawn.
    #[must_use]
    pub fn look(&self, id: u32, button: Button) -> Look {
        let this = Some((id, button));
        match (self.over == this, self.held) {
            (true, Some(held)) if Some(held) == this => Look::Pressed,
            (true, None) => Look::Hovered,
            _ => Look::Idle,
        }
    }

    /// The mouse button was released: the button that was clicked, which is
    /// the held one if the pointer is still over it.
    pub fn release(&mut self) -> Option<(u32, Button)> {
        let held = self.held.take();
        held.filter(|&held| self.over == Some(held))
    }
}

static POINTER: Spinlock<Pointer> = Spinlock::new(Pointer {
    over: None,
    held: None,
});

/// Change the pointer state; returns true if a button's look may differ.
pub fn update<R>(change: impl FnOnce(&mut Pointer) -> R) -> (R, bool) {
    let mut pointer = POINTER.lock();
    let before = *pointer;
    let result = change(&mut pointer);
    (result, *pointer != before)
}

/// Draw the three buttons of window `id` in the colour `ink`.
pub fn draw(
    fb: &FramebufferInfo,
    id: u32,
    (x, y, w): (u32, u32, u32),
    is_maximized: bool,
    ink: u32,
    theme: &Theme,
) {
    let pointer = *POINTER.lock();
    for button in BUTTONS {
        let rect = button_rect(button, x, y, w);
        let look = pointer.look(id, button);
        let ink = paint_background(fb, rect, button, look, ink, theme);
        let left = rect.x0 + (BUTTON_W - ICON) / 2;
        let top = rect.y0 + (HEIGHT - ICON) / 2;
        match button {
            Button::Minimize => draw_rect(fb, left, top + ICON / 2, ICON, 2, ink),
            Button::Maximize if is_maximized => draw_restore(fb, left, top, ink),
            Button::Maximize => draw_rect_outline(fb, left, top, ICON, ICON, ink),
            Button::Close => draw_cross(fb, left, top, ink),
        }
    }
}

/// The hover or pressed fill; returns the colour for the icon on it.
fn paint_background(
    fb: &FramebufferInfo,
    r: Rect,
    button: Button,
    look: Look,
    ink: u32,
    theme: &Theme,
) -> u32 {
    let alpha = match look {
        Look::Idle => return ink,
        Look::Hovered => HOVER_ALPHA,
        Look::Pressed => PRESSED_ALPHA,
    };
    let (top, height) = (r.y0 + EDGE_GAP, HEIGHT - 2 * EDGE_GAP);
    if button == Button::Close {
        let red = if look == Look::Pressed {
            CLOSE_PRESSED
        } else {
            CLOSE_HOVER
        };
        draw_rect(fb, r.x0, top, BUTTON_W, height, red);
        return WHITE;
    }
    blend_rect(fb, r.x0, top, BUTTON_W, height, theme.title_text, alpha);
    ink
}

fn draw_restore(fb: &FramebufferInfo, left: u32, top: u32, ink: u32) {
    let side = ICON - STACK;
    draw_rect_outline(fb, left, top + STACK, side, side, ink);
    draw_rect(fb, left + STACK, top, side, 1, ink);
    draw_rect(fb, left + ICON - 1, top, 1, side, ink);
}

fn draw_cross(fb: &FramebufferInfo, left: u32, top: u32, ink: u32) {
    let far = ICON - 1;
    draw_line(fb, left, top, left + far, top + far, ink);
    draw_line(fb, left + far, top, left, top + far, ink);
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn hit_areas_are_large_and_side_by_side() {
        let rects = BUTTONS.map(|b| button_rect(b, 100, 50, 500));
        for r in rects {
            assert!(r.x1 - r.x0 >= 40 && r.y1 - r.y0 >= 32);
        }
        assert_eq!((rects[0].x1, rects[1].x1), (rects[1].x0, rects[2].x0));
        assert_eq!(rects[2].x1, 598);
    }

    #[test]
    fn every_button_is_found_under_the_pointer() {
        for button in BUTTONS {
            let r = button_rect(button, 10, 20, 300);
            assert_eq!(button_at((r.x0, r.y0), 10, 20, 300), Some(button));
            assert_eq!(button_at((r.x1 - 1, r.y1 - 1), 10, 20, 300), Some(button));
        }
        assert_eq!(button_at((30, 30), 10, 20, 300), None);
        assert_eq!(button_at((300, 52), 10, 20, 300), None);
    }

    #[test]
    fn a_click_needs_press_and_release_on_the_same_button() {
        let close = (4, Button::Close);
        let mut pointer = Pointer {
            over: Some(close),
            held: None,
        };
        assert_eq!(pointer.look(4, Button::Close), Look::Hovered);
        pointer.held = Some(close);
        assert_eq!(pointer.look(4, Button::Close), Look::Pressed);
        assert_eq!(pointer.release(), Some(close));
        pointer.held = Some(close);
        pointer.over = Some((4, Button::Maximize));
        assert_eq!(pointer.look(4, Button::Maximize), Look::Idle);
        assert_eq!(pointer.release(), None);
    }
}
