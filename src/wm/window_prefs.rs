//! Per-app remembered window sizes and positions.
//!
//! Persists `(w, h, x, y, maximized)` per application key to
//! `/sd/etc/lobster_windows.conf` and clamps restored geometry to the current
//! framebuffer resolution so windows never open off-screen after a display
//! mode change.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Default configuration file path on persistent storage.
pub const PREFS_PATH: &str = "/sd/etc/lobster_windows.conf";

/// Minimum restored window width in pixels.
pub const MIN_WIN_W: u32 = 240;
/// Minimum restored window height in pixels.
pub const MIN_WIN_H: u32 = 160;
/// Minimum visible strip kept on-screen when clamping coordinates.
const MIN_VISIBLE_PX: i32 = 48;
/// Default taskbar height reserved when clamping vertically.
pub const DEFAULT_PANEL_H: u32 = 40;

/// Stored geometry and state for one application window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowPref {
    pub w: u32,
    pub h: u32,
    pub x: i32,
    pub y: i32,
    pub maximized: bool,
}

impl WindowPref {
    /// Clamp this preference to fit within `screen_w x (screen_h - panel_h)`.
    #[must_use]
    pub fn clamped(&self, screen_w: u32, screen_h: u32, panel_h: u32) -> Self {
        let usable_h = screen_h.saturating_sub(panel_h).max(MIN_WIN_H);
        let max_w = screen_w.max(MIN_WIN_W);
        let w = self.w.clamp(MIN_WIN_W, max_w);
        let h = self.h.clamp(MIN_WIN_H, usable_h);
        let max_x = screen_w as i32 - MIN_VISIBLE_PX;
        let max_y = usable_h as i32 - MIN_VISIBLE_PX;
        let x = self.x.clamp(0, max_x.max(0));
        let y = self.y.clamp(0, max_y.max(0));
        Self {
            w,
            h,
            x,
            y,
            maximized: self.maximized,
        }
    }
}

/// Collection of per-app window geometry preferences.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowPrefs {
    entries: BTreeMap<String, WindowPref>,
}

impl WindowPrefs {
    /// Create an empty preference table.
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Record or update the preference for `app_key`.
    pub fn set(&mut self, app_key: &str, pref: WindowPref) {
        if app_key.is_empty() {
            return;
        }
        self.entries.insert(String::from(app_key), pref);
    }

    /// Look up the stored preference for `app_key`, clamped to the screen.
    #[must_use]
    pub fn get_clamped(
        &self,
        app_key: &str,
        screen_w: u32,
        screen_h: u32,
        panel_h: u32,
    ) -> Option<WindowPref> {
        self.entries
            .get(app_key)
            .map(|p| p.clamped(screen_w, screen_h, panel_h))
    }

    /// Look up the raw (unclamped) preference for `app_key`.
    #[must_use]
    pub fn get(&self, app_key: &str) -> Option<WindowPref> {
        self.entries.get(app_key).copied()
    }

    /// Number of stored app entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the preference table is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Serialize to a simple line-oriented config format:
    /// `app_key=w,h,x,y,max` (where `max` is `0` or `1`).
    #[must_use]
    pub fn serialize(&self) -> String {
        let mut out = String::from("# LobsterOS remembered window geometry\n");
        for (key, pref) in &self.entries {
            let max_flag = if pref.maximized { 1u8 } else { 0u8 };
            out.push_str(&format!(
                "{}={},{},{},{},{}\n",
                key, pref.w, pref.h, pref.x, pref.y, max_flag
            ));
        }
        out
    }

    /// Parse serialized preferences, silently skipping comments and malformed lines.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut prefs = Self::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((key, pref)) = parse_line(trimmed) {
                prefs.entries.insert(key, pref);
            }
        }
        prefs
    }
}

fn parse_line(line: &str) -> Option<(String, WindowPref)> {
    let (key, rest) = line.split_once('=')?;
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    let parts: Vec<&str> = rest.split(',').collect();
    if parts.len() != 5 {
        return None;
    }
    let w = parts[0].trim().parse::<u32>().ok()?;
    let h = parts[1].trim().parse::<u32>().ok()?;
    let x = parts[2].trim().parse::<i32>().ok()?;
    let y = parts[3].trim().parse::<i32>().ok()?;
    let maximized = match parts[4].trim() {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    Some((
        String::from(key),
        WindowPref {
            w,
            h,
            x,
            y,
            maximized,
        },
    ))
}

/// Load preferences from [`PREFS_PATH`], returning an empty table on error.
#[must_use]
pub fn load_from_disk() -> WindowPrefs {
    match crate::vfs::api::read_file(PREFS_PATH) {
        Ok(bytes) => match core::str::from_utf8(&bytes) {
            Ok(text) => WindowPrefs::parse(text),
            Err(_) => WindowPrefs::new(),
        },
        Err(_) => WindowPrefs::new(),
    }
}

/// Save preferences to [`PREFS_PATH`].
pub fn save_to_disk(prefs: &WindowPrefs) -> Result<(), &'static str> {
    let text = prefs.serialize();
    crate::vfs::api::write_file(PREFS_PATH, text.as_bytes())
        .map(|_| ())
        .map_err(|_| "write failed")
}

/// Process-wide cached preferences (lazily loaded from [`PREFS_PATH`]).
static CACHE: crate::sync::Spinlock<Option<WindowPrefs>> = crate::sync::Spinlock::new(None);

/// Look up a remembered window preference, loading from disk on first access.
#[must_use]
pub fn lookup_clamped(
    app_key: &str,
    screen_w: u32,
    screen_h: u32,
    panel_h: u32,
) -> Option<WindowPref> {
    let mut guard = CACHE.lock();
    let prefs = guard.get_or_insert_with(load_from_disk);
    prefs.get_clamped(app_key, screen_w, screen_h, panel_h)
}

/// Record `pref` for `app_key` in the cache and persist best-effort to disk.
pub fn record_and_save(app_key: &str, pref: WindowPref) {
    if app_key.is_empty() {
        return;
    }
    let snapshot = {
        let mut guard = CACHE.lock();
        let prefs = guard.get_or_insert_with(load_from_disk);
        prefs.set(app_key, pref);
        prefs.clone()
    };
    let _ = save_to_disk(&snapshot);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_serialize_parse() {
        let mut prefs = WindowPrefs::new();
        prefs.set(
            "terminal",
            WindowPref {
                w: 960,
                h: 640,
                x: 80,
                y: 40,
                maximized: false,
            },
        );
        prefs.set(
            "editor",
            WindowPref {
                w: 1200,
                h: 800,
                x: 0,
                y: 0,
                maximized: true,
            },
        );
        let text = prefs.serialize();
        let parsed = WindowPrefs::parse(&text);
        assert_eq!(parsed, prefs);
        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn parse_skips_comments_and_bad_lines() {
        let input = "\
# comment
invalid_no_equals
=100,200,0,0,0
bad_count=100,200,0
bad_flag=400,300,10,20,yes
files=800,500,50,60,1
";
        let prefs = WindowPrefs::parse(input);
        assert_eq!(prefs.len(), 1);
        assert_eq!(
            prefs.get("files"),
            Some(WindowPref {
                w: 800,
                h: 500,
                x: 50,
                y: 60,
                maximized: true,
            })
        );
    }

    #[test]
    fn clamp_enforces_screen_and_min_bounds() {
        let oversized = WindowPref {
            w: 4000,
            h: 3000,
            x: 2500,
            y: 2000,
            maximized: false,
        };
        let clamped = oversized.clamped(1920, 1080, 40);
        assert_eq!(clamped.w, 1920);
        assert_eq!(clamped.h, 1040);
        assert!(clamped.x <= 1920 - MIN_VISIBLE_PX);
        assert!(clamped.y <= 1040 - MIN_VISIBLE_PX);

        let tiny = WindowPref {
            w: 10,
            h: 10,
            x: -50,
            y: -20,
            maximized: true,
        };
        let clamped_tiny = tiny.clamped(1280, 720, 40);
        assert_eq!(clamped_tiny.w, MIN_WIN_W);
        assert_eq!(clamped_tiny.h, MIN_WIN_H);
        assert_eq!(clamped_tiny.x, 0);
        assert_eq!(clamped_tiny.y, 0);
        assert!(clamped_tiny.maximized);
    }
}
