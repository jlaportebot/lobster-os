//! Window-manager keyboard shortcuts, keyed by Set-1 scancodes.
//!
//! QEMU (and `lobstervm key`) deliver Set-1 make codes, the same space the
//! Files app, lock screen and terminal already use. The table lives here as a
//! pure function so the mapping is host-testable.

/// Set-1 scancode of `Escape`.
pub(crate) const SC_ESC: u8 = 0x01;
/// Set-1 scancode of the `1` key (workspaces 1-4 are `0x02..=0x05`).
pub(crate) const SC_DIGIT_1: u8 = 0x02;
/// Set-1 scancode of the `4` key.
pub(crate) const SC_DIGIT_4: u8 = 0x05;
/// Set-1 scancode of `Tab`.
pub const SC_TAB: u8 = 0x0F;
/// Set-1 scancode of `S`.
pub(crate) const SC_S: u8 = 0x1F;
/// Set-1 scancode of `D`.
pub(crate) const SC_D: u8 = 0x20;
/// Set-1 scancode of `Print Screen` (`E0 37`).
pub(crate) const SC_PRINT_SCREEN: u8 = 0x37;
/// Set-1 scancode of `SysRq` (`Alt+PrintScreen`).
pub(crate) const SC_SYSREQ: u8 = 0x54;
/// Set-1 scancode of `F4`.
pub(crate) const SC_F4: u8 = 0x3E;
/// Set-1 scancode of the up arrow.
pub(crate) const SC_UP: u8 = 0x48;
/// Set-1 scancode of the left arrow.
pub(crate) const SC_LEFT: u8 = 0x4B;
/// Set-1 scancode of the right arrow.
pub(crate) const SC_RIGHT: u8 = 0x4D;
/// Set-1 scancode of the down arrow.
pub(crate) const SC_DOWN: u8 = 0x50;
/// Set-1 scancode of Page Up.
pub(crate) const SC_PAGE_UP: u8 = 0x49;
/// Set-1 scancode of Page Down.
pub(crate) const SC_PAGE_DOWN: u8 = 0x51;
/// Set-1 scancode of Home.
pub(crate) const SC_HOME: u8 = 0x47;
/// Set-1 scancode of End.
pub(crate) const SC_END: u8 = 0x4F;

/// An action a window-manager shortcut asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    /// Super+D: minimise every window.
    ShowDesktop,
    /// Super+Left: snap the focused window to the left half.
    SnapLeft,
    /// Super+Right: snap the focused window to the right half.
    SnapRight,
    /// Super+Up: maximise the focused window.
    Maximize,
    /// Super+Down: minimise the focused window.
    Minimize,
    /// Super+Alt+1..4: switch to the workspace with this index.
    Workspace(usize),
    /// Alt+F4: close the focused window.
    CloseWindow,
    /// PrintScreen: save a full-screen PNG screenshot to `~/Pictures`.
    ScreenshotScreen,
    /// Alt+PrintScreen: save a PNG screenshot of the focused window.
    ScreenshotWindow,
    /// Super+Shift+S: save a PNG screenshot of the selected/active area.
    ScreenshotArea,
}

/// Format the default screenshot destination path for a timestamp in seconds.
#[must_use]
pub fn screenshot_path(secs: u64) -> alloc::string::String {
    alloc::format!("/home/user/Pictures/screenshot-{secs}.png")
}

/// Map a key press plus modifier state to a shortcut, if any.
#[must_use]
pub fn lookup(scancode: u8, super_held: bool, alt_held: bool) -> Option<Shortcut> {
    lookup_with_modifiers(scancode, super_held, alt_held, false, false)
}

/// Map a key press plus modifier state (including Shift) to a shortcut, if any.
#[must_use]
pub fn lookup_with_shift(
    scancode: u8,
    super_held: bool,
    alt_held: bool,
    shift_held: bool,
) -> Option<Shortcut> {
    lookup_with_modifiers(scancode, super_held, alt_held, shift_held, false)
}

/// Map a key press plus modifier state (including Shift and E0 extended prefix) to a shortcut.
#[must_use]
pub fn lookup_with_modifiers(
    scancode: u8,
    super_held: bool,
    alt_held: bool,
    shift_held: bool,
    extended: bool,
) -> Option<Shortcut> {
    let is_print_screen = scancode == SC_PRINT_SCREEN && extended;
    if alt_held && !super_held && (scancode == SC_SYSREQ || is_print_screen) {
        return Some(Shortcut::ScreenshotWindow);
    }
    if !super_held && !alt_held && is_print_screen {
        return Some(Shortcut::ScreenshotScreen);
    }
    if alt_held && !super_held && scancode == SC_F4 {
        return Some(Shortcut::CloseWindow);
    }
    if !super_held {
        return None;
    }
    if shift_held && !alt_held && scancode == SC_S {
        return Some(Shortcut::ScreenshotArea);
    }
    if alt_held {
        return workspace_for(scancode).map(Shortcut::Workspace);
    }
    match scancode {
        SC_D => Some(Shortcut::ShowDesktop),
        SC_LEFT => Some(Shortcut::SnapLeft),
        SC_RIGHT => Some(Shortcut::SnapRight),
        SC_UP => Some(Shortcut::Maximize),
        SC_DOWN => Some(Shortcut::Minimize),
        _ => None,
    }
}

#[cfg(test)]
/// Whether `(scancode, super_held, alt_held)` is a shortcut the window
/// manager actually handles. Used by the Help app to validate its shortcut
/// table against this mapping so the documented keys can never drift from
/// what `lookup` implements.
#[must_use]
pub(crate) fn is_registered(scancode: u8, super_held: bool, alt_held: bool) -> bool {
    lookup(scancode, super_held, alt_held).is_some()
}

fn workspace_for(scancode: u8) -> Option<usize> {
    (SC_DIGIT_1..=SC_DIGIT_4)
        .contains(&scancode)
        .then(|| usize::from(scancode - SC_DIGIT_1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_f4_is_set1_0x3e() {
        assert_eq!(lookup(0x3E, false, true), Some(Shortcut::CloseWindow));
    }

    #[test]
    fn f4_without_alt_does_nothing() {
        assert_eq!(lookup(0x3E, false, false), None);
    }

    #[test]
    fn alt_escape_no_longer_closes_windows() {
        assert_eq!(lookup(0x29, false, true), None);
        assert_eq!(lookup(0x01, false, true), None);
    }

    #[test]
    fn super_arrows_use_set1_codes() {
        assert_eq!(lookup(0x4B, true, false), Some(Shortcut::SnapLeft));
        assert_eq!(lookup(0x4D, true, false), Some(Shortcut::SnapRight));
        assert_eq!(lookup(0x48, true, false), Some(Shortcut::Maximize));
        assert_eq!(lookup(0x50, true, false), Some(Shortcut::Minimize));
    }

    #[test]
    fn super_d_shows_desktop() {
        assert_eq!(lookup(0x20, true, false), Some(Shortcut::ShowDesktop));
    }

    #[test]
    fn workspace_digits_map_to_indices() {
        assert_eq!(lookup(0x02, true, true), Some(Shortcut::Workspace(0)));
        assert_eq!(lookup(0x05, true, true), Some(Shortcut::Workspace(3)));
        assert_eq!(lookup(0x06, true, true), None);
    }

    #[test]
    fn is_registered_matches_lookup() {
        assert!(is_registered(0x48, true, false)); // Super+Up
        assert!(is_registered(0x3E, false, true)); // Alt+F4
        assert!(is_registered(0x02, true, true)); // Super+Alt+1
        assert!(!is_registered(0x48, false, false)); // Up alone is not a shortcut
        assert!(!is_registered(0x00, true, false)); // nothing
    }

    #[test]
    fn screenshot_shortcuts_and_path() {
        // 0x37 without E0 is Numpad '*', must NOT trigger PrintScreen.
        assert_eq!(lookup(SC_PRINT_SCREEN, false, false), None);
        assert_eq!(
            lookup_with_modifiers(SC_PRINT_SCREEN, false, false, false, false),
            None
        );
        // E0 0x37 triggers PrintScreen.
        assert_eq!(
            lookup_with_modifiers(SC_PRINT_SCREEN, false, false, false, true),
            Some(Shortcut::ScreenshotScreen)
        );
        assert_eq!(
            lookup(SC_SYSREQ, false, true),
            Some(Shortcut::ScreenshotWindow)
        );
        assert_eq!(
            lookup_with_modifiers(SC_PRINT_SCREEN, false, true, false, true),
            Some(Shortcut::ScreenshotWindow)
        );
        assert_eq!(
            lookup_with_shift(SC_S, true, false, true),
            Some(Shortcut::ScreenshotArea)
        );
        assert_eq!(screenshot_path(42), "/home/user/Pictures/screenshot-42.png");
    }
}
