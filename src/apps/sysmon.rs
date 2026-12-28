//! System Monitor app — CPU, memory, network, temperature
//!
//! Real-time system resource display in a window manager app.

use crate::display::fb;
use crate::display::graphics;
use alloc::format;

const APP_NAME: &str = "System Monitor";

/// System monitor app state
pub struct SystemMonitor {
    cpu_history: [[u32; 4]; 60],
    mem_history: [u64; 60],
    net_rx_history: [u64; 60],
    net_tx_history: [u64; 60],
    sample_idx: usize,
    running: bool,
}

impl SystemMonitor {
    pub fn new() -> Self {
        Self {
            cpu_history: [[0; 4]; 60],
            mem_history: [0; 60],
            net_rx_history: [0; 60],
            net_tx_history: [0; 60],
            sample_idx: 0,
            running: true,
        }
    }

    /// Take a sample of current system state
    pub fn sample(&mut self) {
        let (total, allocated, _first_free) = crate::memory::frame_alloc::stats();
        self.mem_history[self.sample_idx] = (allocated * 4096) as u64;
        let _ = total;
        self.sample_idx = (self.sample_idx + 1) % 60;
    }

    /// Render the system monitor
    pub fn render(&self, x: u32, y: u32, width: u32, height: u32) {
        let info = fb::get_info();

        // Uniform themed window frame (replaces the per-app title bar)
        let (_cx, _cy, _cw, _ch) = crate::wm::window_frame::draw_frame(
            &info,
            crate::wm::window::find_by_title(APP_NAME).unwrap_or(0),
            x,
            y,
            width,
            height,
            APP_NAME,
            true,
        );
        self.render_pane(&info, x, y, width, height);
    }

    /// Render the monitor content into a client region (no window frame) —
    /// used by the merged Task Manager.
    pub fn render_pane(
        &self,
        info: &crate::display::fb::FramebufferInfo,
        x: u32,
        y: u32,
        width: u32,
        _height: u32,
    ) {
        let th = crate::wm::theme::current();
        let bg = th.win_bg;
        let fg = th.label_text;
        let dim = th.label_text_dim;

        let (total_frames, alloc_frames, _first_free) = crate::memory::frame_alloc::stats();
        let used_mb = (alloc_frames.saturating_mul(4096)) / (1024 * 1024);
        let total_mb = (total_frames.saturating_mul(4096)) / (1024 * 1024);
        let pct = if total_frames > 0 {
            ((alloc_frames as u64).saturating_mul(100) / (total_frames as u64)) as u32
        } else {
            0
        };

        let mem_y = y + 20;
        graphics::draw_text(info, x + 8, mem_y, "Memory", fg, bg);

        let bar_w = width.saturating_sub(24);
        let fill_w = (bar_w.saturating_mul(pct.min(100))) / 100;
        graphics::draw_rect(info, x + 8, mem_y + 20, bar_w, 16, th.btn_bg);
        graphics::draw_rect(
            info,
            x + 8,
            mem_y + 20,
            fill_w,
            16,
            crate::wm::theme::accent_color(),
        );

        let mem_str = format!("{} MB / {} MB used ({}%)", used_mb, total_mb, pct);
        graphics::draw_text(info, x + 8, mem_y + 42, &mem_str, dim, bg);

        let frames_str = format!("{} / {} frames allocated", alloc_frames, total_frames);
        graphics::draw_text(info, x + 8, mem_y + 62, &frames_str, dim, bg);
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn close(&mut self) {
        self.running = false;
    }
}

impl Default for SystemMonitor {
    fn default() -> Self {
        Self::new()
    }
}

pub fn init() {
    crate::println!("[apps] System Monitor initialized");
}

#[cfg(feature = "qemu_raspi5b")]
/// Global System Monitor instance
static mut SYSTEM_MONITOR: Option<SystemMonitor> = None;

#[cfg(feature = "qemu_raspi5b")]
/// Get the global System Monitor instance
fn get_system_monitor() -> &'static mut SystemMonitor {
    unsafe {
        if SYSTEM_MONITOR.is_none() {
            SYSTEM_MONITOR = Some(SystemMonitor::new());
        }
        SYSTEM_MONITOR
            .as_mut()
            .expect("SystemMonitor not initialized")
    }
}

/// Render System Monitor to its window (QEMU direct-to-framebuffer mode)
#[cfg(feature = "qemu_raspi5b")]
pub fn render_to_windows(fb: &crate::display::fb::FramebufferInfo) {
    // Find the System Monitor window by title
    if let Some(win_id) = crate::wm::window::find_by_title("System Monitor") {
        if let Some(win) = crate::wm::window::get(win_id) {
            if win.active {
                let monitor = get_system_monitor();
                // Client area: x+2, y+24, w-4, h-26 (accounting for border + title bar)
                let cx = win.x + 2;
                let cy = win.y + 24;
                let cw = win.w.saturating_sub(4);
                let ch = win.h.saturating_sub(26);
                // The monitor draws through fb::get_info(); selecting the window's
                // surface as the render target routes it there.
                let _surface = crate::wm::scene::window_target(win_id, fb);
                monitor.render(cx, cy, cw, ch);
            }
        }
    }
}
