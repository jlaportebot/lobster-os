//! The window stack: which windows exist, where they are, which are shown
//! and in what order. Drawing them is [`crate::wm::scene`]'s job; every
//! change made here damages the affected part of the screen there.

use crate::display::fb::FramebufferInfo;
use crate::println;
use crate::sync::spinlock::Spinlock;
use crate::wm::scene;

/// Maximum number of windows the stack tracks.
pub(super) const MAX_LAYERS: usize = 32;

/// One window as the compositor sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layer {
    /// Window id.
    pub id: u32,
    /// Left edge on screen.
    pub x: u32,
    /// Top edge on screen.
    pub y: u32,
    /// Width in pixels.
    pub w: u32,
    /// Height in pixels.
    pub h: u32,
    /// Stacking order; larger is nearer the viewer.
    pub z_order: u32,
    /// False while minimised or on another workspace.
    pub visible: bool,
}

impl Layer {
    const EMPTY: Layer = Layer {
        id: 0,
        x: 0,
        y: 0,
        w: 0,
        h: 0,
        z_order: 0,
        visible: false,
    };

    fn bounds(&self) -> scene::Rect {
        scene::Rect::from_xywh(self.x, self.y, self.w, self.h)
    }
}

/// A fixed-capacity list of layers, so reading the stack never allocates.
pub struct Layers {
    items: [Layer; MAX_LAYERS],
    len: usize,
}

impl Layers {
    const fn new() -> Self {
        Self {
            items: [Layer::EMPTY; MAX_LAYERS],
            len: 0,
        }
    }

    fn find_mut(&mut self, id: u32) -> Option<&mut Layer> {
        self.items[..self.len]
            .iter_mut()
            .find(|layer| layer.id == id)
    }
}

impl core::ops::Deref for Layers {
    type Target = [Layer];

    fn deref(&self) -> &[Layer] {
        &self.items[..self.len]
    }
}

static LAYERS: Spinlock<Layers> = Spinlock::new(Layers::new());

/// Forget every window.
pub fn init() {
    LAYERS.lock().len = 0;
    mark_full_redraw();
}

/// Add a visible window on top of the given stacking order.
pub fn add_layer(id: u32, x: u32, y: u32, w: u32, h: u32) {
    let layer = Layer {
        id,
        x,
        y,
        w,
        h,
        z_order: id,
        visible: true,
    };
    {
        let mut layers = LAYERS.lock();
        let slot = layers.len;
        if slot >= MAX_LAYERS {
            println!("[compositor] Layer table full, cannot add id={}", id);
            return;
        }
        layers.items[slot] = layer;
        layers.len += 1;
    }
    scene::damage_window_area(layer.bounds());
}

/// Remove a window from the stack.
pub fn remove_layer(id: u32) {
    let removed = {
        let mut layers = LAYERS.lock();
        let Some(index) = layers.iter().position(|layer| layer.id == id) else {
            return;
        };
        let removed = layers.items[index];
        let len = layers.len;
        layers.items.copy_within(index + 1..len, index);
        layers.len -= 1;
        removed
    };
    scene::damage_window_area(removed.bounds());
}

/// Apply `change` to one window and damage where it was and where it is.
fn change_layer(id: u32, change: impl FnOnce(&mut Layer)) {
    let (before, after) = {
        let mut layers = LAYERS.lock();
        let Some(layer) = layers.find_mut(id) else {
            return;
        };
        let before = layer.bounds();
        change(layer);
        (before, layer.bounds())
    };
    scene::damage_window_area(before);
    scene::damage_window_area(after);
}

/// Move or resize a window.
pub fn update_layer(id: u32, x: u32, y: u32, w: u32, h: u32) {
    change_layer(id, |layer| {
        (layer.x, layer.y, layer.w, layer.h) = (x, y, w, h);
    });
}

/// Show or hide a window.
pub fn set_layer_visible(id: u32, visible: bool) {
    change_layer(id, |layer| layer.visible = visible);
}

/// Bring a window to the front.
pub fn raise_layer(id: u32) {
    let top = LAYERS.lock().iter().map(|l| l.z_order).max().unwrap_or(0);
    change_layer(id, |layer| layer.z_order = top + 1);
}

/// Stacking order of a window (0 if absent), used to route focus and clicks.
#[must_use]
pub fn layer_z_order(id: u32) -> u32 {
    LAYERS
        .lock()
        .iter()
        .find(|layer| layer.id == id)
        .map_or(0, |layer| layer.z_order)
}

/// One window of the stack.
#[must_use]
pub fn layer(id: u32) -> Option<Layer> {
    LAYERS.lock().iter().find(|layer| layer.id == id).copied()
}

/// Visible windows sorted bottom-most first (the order to paint them in).
#[must_use]
pub fn visible_layers_bottom_to_top() -> Layers {
    let mut visible = Layers::new();
    for layer in LAYERS.lock().iter().filter(|layer| layer.visible) {
        visible.items[visible.len] = *layer;
        visible.len += 1;
    }
    let len = visible.len;
    visible.items[..len].sort_unstable_by_key(|layer| layer.z_order);
    visible
}

/// Repaint the whole screen at the next frame.
pub fn mark_full_redraw() {
    scene::damage_all();
}

/// The screen: the device framebuffer, which follows display mode changes.
#[must_use]
pub fn fb_info() -> Option<FramebufferInfo> {
    let device = crate::display::fb::device_info();
    (device.width != 0).then_some(device)
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    fn visible_ids() -> alloc::vec::Vec<u32> {
        visible_layers_bottom_to_top()
            .iter()
            .map(|layer| layer.id)
            .collect()
    }

    #[test]
    fn raising_and_hiding_changes_the_paint_order() {
        let _guard = crate::test_support::serial_guard();
        init();
        for id in 1..=3 {
            add_layer(id, 0, 0, 10, 10);
        }
        assert_eq!(visible_ids(), [1, 2, 3]);
        raise_layer(1);
        assert_eq!(visible_ids(), [2, 3, 1]);
        assert!(layer_z_order(1) > layer_z_order(3));
        set_layer_visible(3, false);
        assert_eq!(visible_ids(), [2, 1]);
        remove_layer(2);
        assert_eq!(visible_ids(), [1]);
        init();
    }
}
