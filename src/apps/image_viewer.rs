//! Image Viewer app — display BMP images and generated patterns
//!
//! Supports basic BMP file rendering with zoom and pan.

use crate::display::fb;
use crate::display::graphics;
use alloc::string::String;

const APP_NAME: &str = "Image Viewer";

/// Image viewer state
pub struct ImageViewer {
    image_w: u32,
    image_h: u32,
    zoom: u32,
    offset_x: i32,
    offset_y: i32,
    running: bool,
    file_path: String,
}

impl ImageViewer {
    pub fn new() -> Self {
        Self {
            image_w: 0,
            image_h: 0,
            zoom: 100,
            offset_x: 0,
            offset_y: 0,
            running: true,
            file_path: String::new(),
        }
    }

    /// Load a BMP image from VFS
    pub fn load_bmp(&mut self, path: &str) -> Result<(), &'static str> {
        self.load_file(path)
    }

    /// Load and decode a PNG, JPEG, or BMP file from the VFS.
    pub fn load_file(&mut self, path: &str) -> Result<(), &'static str> {
        let data = crate::vfs::api::read_file(path).map_err(|_| "failed to read image file")?;
        self.load_bytes(path, &data)
    }

    /// Decode PNG, JPEG, or BMP bytes held in memory.
    pub fn load_bytes(&mut self, path: &str, data: &[u8]) -> Result<(), &'static str> {
        let img = decode_any(data).map_err(image_error_str)?;
        self.file_path = String::from(path);
        self.image_w = img.width;
        self.image_h = img.height;
        Ok(())
    }

    /// Generate a test pattern (gradient) for display
    pub fn show_test_pattern(&mut self) {
        self.image_w = 320;
        self.image_h = 240;
        self.file_path = String::from("test-pattern");
    }

    pub fn zoom_in(&mut self) {
        if self.zoom < 400 {
            self.zoom += 25;
        }
    }

    pub fn zoom_out(&mut self) {
        if self.zoom > 25 {
            self.zoom -= 25;
        }
    }

    pub fn pan(&mut self, dx: i32, dy: i32) {
        self.offset_x += dx;
        self.offset_y += dy;
    }

    pub fn reset_view(&mut self) {
        self.zoom = 100;
        self.offset_x = 0;
        self.offset_y = 0;
    }

    /// Render the image viewer
    pub fn render(&self, x: u32, y: u32, width: u32, height: u32) {
        let info = fb::get_info();

        // Title bar
        graphics::draw_rect(&info, x, y, width, 28, 0x2D2D30);
        graphics::draw_text(&info, x + 8, y + 6, APP_NAME, 0xFFFFFF, 0x2D2D30);

        let zoom_str = alloc::format!("Zoom: {}%", self.zoom);
        graphics::draw_text(&info, x + width - 80, y + 6, &zoom_str, 0xAAAACC, 0x2D2D30);

        // Image area background
        let img_y = y + 28;
        let img_h = height.saturating_sub(28);
        graphics::draw_rect(&info, x, img_y, width, img_h, 0x0A0A0A);

        // Draw a checkerboard pattern to indicate transparency
        let checker_size = 16u32;
        let mut cy = img_y;
        while cy < img_y + img_h {
            let mut cx = x;
            let row = (cy - img_y) / checker_size;
            while cx < x + width {
                let col = (cx - x) / checker_size;
                let color = if (row + col).is_multiple_of(2) {
                    0x1A1A1A
                } else {
                    0x2A2A2A
                };
                graphics::draw_rect(&info, cx, cy, checker_size, checker_size, color);
                cx += checker_size;
            }
            cy += checker_size;
        }

        // Draw image or placeholder
        if self.image_w > 0 {
            // Draw a gradient as placeholder for the image
            let draw_w = self.image_w * self.zoom / 100;
            let draw_h = self.image_h * self.zoom / 100;
            let draw_x = x as i32 + (width as i32 - draw_w as i32) / 2 + self.offset_x;
            let draw_y = img_y as i32 + (img_h as i32 - draw_h as i32) / 2 + self.offset_y;

            if draw_x >= 0 && draw_y >= 0 {
                let dx = draw_x as u32;
                let dy = draw_y as u32;
                let dw = draw_w.min(width);
                let dh = draw_h.min(img_h);

                // Draw gradient placeholder
                for row in 0..dh.min(draw_h) {
                    let r = (row * 255) / dh.max(1);
                    let color = 0xFF000000 | (r << 16) | (100 << 8) | 200;
                    graphics::draw_rect(&info, dx, dy + row, dw, 1, color);
                }
            }
        } else {
            graphics::draw_text(
                &info,
                x + 20,
                img_y + 20,
                "No image loaded",
                0x666688,
                0x0A0A0A,
            );
            graphics::draw_text(
                &info,
                x + 20,
                img_y + 40,
                "Right-click to open file",
                0x444466,
                0x0A0A0A,
            );
        }

        // Status bar
        let status_y = y + height - 20;
        let status = if self.image_w > 0 {
            alloc::format!("{}x{} | {}", self.image_w, self.image_h, self.file_path)
        } else {
            String::from("No file loaded")
        };
        graphics::draw_rect(&info, x, status_y, width, 20, 0x1A1A1A);
        graphics::draw_text(&info, x + 8, status_y + 4, &status, 0x666688, 0x1A1A1A);
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn close(&mut self) {
        self.running = false;
    }
}

impl Default for ImageViewer {
    fn default() -> Self {
        Self::new()
    }
}

pub fn init() {
    crate::println!("[apps] Image Viewer initialized");
}

// ═══════════════════════════════════════════════════════════════════════
// Real BMP image rendering (B6.1) — QEMU direct-FB path
// ═══════════════════════════════════════════════════════════════════════

pub mod bmp_view {
    use crate::wm::window;

    /// Decoded BMP (24/32-bit, bottom-up or top-down)
    pub struct BmpImage {
        pub width: u32,
        pub height: u32,
        /// ARGB pixels, row-major, top-down
        pub pixels: alloc::vec::Vec<u32>,
    }

    /// Parse a BMP file body. Returns None on unsupported formats.
    pub fn parse_bmp(data: &[u8]) -> Option<BmpImage> {
        if data.len() < 54 || &data[0..2] != b"BM" {
            return None;
        }
        let pixel_offset = u32::from_le_bytes([data[10], data[11], data[12], data[13]]) as usize;
        let width = i32::from_le_bytes([data[18], data[19], data[20], data[21]]);
        let height_raw = i32::from_le_bytes([data[22], data[23], data[24], data[25]]);
        let bpp = u16::from_le_bytes([data[28], data[29]]);
        if width <= 0 || height_raw == 0 || !(24..=32).contains(&bpp) {
            return None;
        }
        let top_down = height_raw < 0;
        let height = height_raw.unsigned_abs();
        let w = width as u32;
        let h = height as u32;
        let bytes_pp = (bpp / 8) as usize;
        let row_size = ((w as usize * bytes_pp) + 3) & !3; // 4-byte aligned

        let mut pixels = alloc::vec::Vec::with_capacity((w * h) as usize);
        for row in 0..h {
            let src_row = if top_down { row } else { h - 1 - row };
            let base = pixel_offset + src_row as usize * row_size;
            if base + row_size > data.len() {
                return None;
            }
            for col in 0..w {
                let o = base + col as usize * bytes_pp;
                let b = data[o] as u32;
                let g = data[o + 1] as u32;
                let r = data[o + 2] as u32;
                let a = if bytes_pp == 4 {
                    data[o + 3] as u32
                } else {
                    0xFF
                };
                // Store as ARGB; the fb swizzle happens at draw time via fx().
                pixels.push((a << 24) | (r << 16) | (g << 8) | b);
            }
        }
        Some(BmpImage {
            width: w,
            height: h,
            pixels,
        })
    }

    /// Size of a newly opened viewer window.
    const VIEWER_W: u32 = 640;
    const VIEWER_H: u32 = 520;
    /// Screen height kept free for the taskbar when centring the window.
    const TASKBAR_ALLOWANCE: u32 = 48;

    static mut IMAGE: Option<BmpImage> = None;
    static mut SOURCE: alloc::string::String = alloc::string::String::new();
    static DIALOG: crate::sync::Spinlock<Option<crate::wm::file_dialog::FileDialog>> =
        crate::sync::Spinlock::new(None);

    /// Open the modal Open File dialog for Image Viewer.
    pub fn open_dialog(dir: &str) {
        let mut dlg = crate::wm::file_dialog::FileDialog::new(
            crate::wm::file_dialog::DialogMode::Open,
            dir,
            "",
        );
        dlg.populate_from_vfs(dir);
        *DIALOG.lock() = Some(dlg);
        crate::wm::dirty::mark();
    }

    /// Handle one HID scancode when Image Viewer is the focused window.
    pub fn handle_key(scancode: u8) -> bool {
        use crate::usb::hid;
        use crate::wm::file_dialog::DialogAction;
        if window::get_title(window::focused_id()) != super::APP_NAME {
            return false;
        }
        const SC_O: u8 = 0x18;
        let action = {
            let mut guard = DIALOG.lock();
            match guard.as_mut() {
                Some(dlg) => {
                    let act = dlg.handle_key(scancode, hid::shift_held());
                    if matches!(act, DialogAction::NavigateDir(_)) {
                        if let DialogAction::NavigateDir(ref dir) = act {
                            dlg.populate_from_vfs(dir);
                        }
                    } else if !matches!(act, DialogAction::None) {
                        *guard = None;
                    }
                    Some(act)
                }
                None => None,
            }
        };
        if let Some(act) = action {
            if let DialogAction::OpenFile(path) = act {
                if let Err(err) = open(&path) {
                    let msg = alloc::format!("{path}: {err}");
                    crate::wm::notifications::error(super::APP_NAME, &msg);
                }
            }
            crate::wm::dirty::mark();
            return true;
        }
        if hid::ctrl_held() && scancode == SC_O {
            open_dialog(&crate::users::home_path());
            return true;
        }
        false
    }

    /// Load a PNG, JPEG, or BMP from disk into the viewer (creates the window if needed).
    pub fn open(path: &str) -> Result<(), &'static str> {
        let data = crate::vfs::api::read_file(path).map_err(|_| "cannot read file")?;
        let decoded = super::decode_any(&data).map_err(super::image_error_str)?;
        let img = BmpImage {
            width: decoded.width,
            height: decoded.height,
            pixels: decoded.pixels,
        };
        unsafe {
            IMAGE = Some(img);
            SOURCE = alloc::string::String::from(path);
        }
        match window::find_by_title("Image Viewer") {
            Some(id) => {
                window::focus(id);
                Ok(())
            }
            None => {
                let screen = crate::display::fb::get_info();
                let x = screen.width.saturating_sub(VIEWER_W) / 2;
                let y = screen.height.saturating_sub(VIEWER_H + TASKBAR_ALLOWANCE) / 2;
                window::create(x, y, VIEWER_W, VIEWER_H, "Image Viewer")
                    .map(|_| ())
                    .ok_or("window create failed")
            }
        }
    }

    /// Render into the Image Viewer window (called from wm::tick).
    pub fn render_to_windows(fb: &crate::display::fb::FramebufferInfo) {
        let Some(win_id) = window::find_by_title("Image Viewer") else {
            return;
        };
        let Some((x, y, w, h)) = window::get_info(win_id) else {
            return;
        };
        let focused = window::focused_id() == win_id;
        let fb = &crate::wm::scene::window_target(win_id, fb);
        let (cx, cy, cw, ch) =
            crate::wm::window_frame::draw_frame(fb, win_id, x, y, w, h, "Image Viewer", focused);

        let theme = crate::wm::theme::current();
        unsafe {
            match IMAGE.as_ref() {
                Some(img) => {
                    // Center + fit-scale the image into the client area
                    let scale_x = cw as u32 * 100 / img.width.max(1);
                    let scale_y = ch as u32 * 100 / img.height.max(1);
                    let scale = scale_x.min(scale_y).min(100); // never upscale > 1:1
                    let dw = img.width * scale / 100;
                    let dh = img.height * scale / 100;
                    let dx = cx + (cw.saturating_sub(dw)) / 2;
                    let dy = cy + (ch.saturating_sub(dh)) / 2;

                    for py in 0..dh {
                        for px in 0..dw {
                            let sx = px * img.width / dw.max(1);
                            let sy = py * img.height / dh.max(1);
                            let argb = img.pixels[(sy * img.width + sx) as usize];
                            crate::display::graphics::draw_pixel(fb, dx + px, dy + py, argb);
                        }
                    }
                }
                None => {
                    crate::display::graphics::draw_rect(fb, cx, cy, cw, ch, theme.win_bg);
                    crate::display::graphics::draw_text(
                        fb,
                        cx + 12,
                        cy + 14,
                        "No image loaded — 'image <path-to-bmp>'",
                        theme.label_text_dim,
                        theme.win_bg,
                    );
                }
            }
        }
        if let Some(dlg) = DIALOG.lock().as_ref() {
            let dw = cw.min(480);
            let dh = ch.min(320);
            let dx = cx + (cw.saturating_sub(dw)) / 2;
            let dy = cy + (ch.saturating_sub(dh)) / 2;
            crate::wm::file_dialog_draw::draw(fb, dlg, dx, dy, dw, dh);
        }
    }
}

/// Shell: load an image into the viewer.
pub fn open_image(path: &str) -> Result<(), &'static str> {
    bmp_view::open(path)
}

/// Keyboard routing for the focused Image Viewer window.
pub fn handle_key(scancode: u8) -> bool {
    bmp_view::handle_key(scancode)
}

/// Decode a PNG, JPEG, or uncompressed 24/32-bit BMP image held in memory.
pub fn decode_any(
    data: &[u8],
) -> Result<crate::display::image::Image, crate::display::image::ImageError> {
    if data.starts_with(b"BM") {
        let bmp = bmp_view::parse_bmp(data)
            .ok_or(crate::display::image::ImageError::Corrupt("invalid BMP"))?;
        return Ok(crate::display::image::Image {
            width: bmp.width,
            height: bmp.height,
            pixels: bmp.pixels,
        });
    }
    crate::display::image::decode(data)
}

fn image_error_str(err: crate::display::image::ImageError) -> &'static str {
    use crate::display::image::ImageError;
    match err {
        ImageError::NotRecognised => "unrecognised image format",
        ImageError::Truncated => "truncated image file",
        ImageError::Corrupt(msg) => msg,
        ImageError::Unsupported(msg) => msg,
        ImageError::TooLarge => "image too large",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_png_encode_output() {
        let pixels = alloc::vec![0xFFFF0000u32, 0xFF00FF00, 0xFF0000FF, 0xFFFFFFFF];
        let png = crate::display::png_encode::encode_argb(2, 2, &pixels);
        let decoded = decode_any(&png).expect("png should decode");
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 2);
        assert_eq!(decoded.pixels.len(), 4);
    }

    #[test]
    fn rejects_corrupt_header_and_bad_bmp() {
        assert!(decode_any(b"NOT_AN_IMAGE").is_err());
        assert!(decode_any(b"BMshort").is_err());
        let mut viewer = ImageViewer::new();
        assert!(viewer
            .load_bytes("/sd/bad.png", b"\x89PNG\r\n\x1a\n")
            .is_err());
    }
}
