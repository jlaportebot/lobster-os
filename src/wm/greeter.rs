//! Boot-time login greeter. It drives the same overlay as the lock screen
//! (`wm::lock`) from its own small poll loop, because the desktop is not
//! composited yet: account list, password entry, cooldown and the
//! 5-wrong-tries lockout are shared with Super+L and log out.

use crate::display::fb;
use crate::usb::hid;
use crate::wm::{cursor, input, lock};

/// True when the greeter should be shown at boot: more than one login
/// account, any login account protected by a password, or first-boot setup
/// marker `/etc/lobster/needs-setup` is present.
pub fn needed() -> bool {
    let needs_setup = crate::vfs::api::stat("/etc/lobster/needs-setup").is_some();
    needs_setup || lock::greeter_needed()
}

fn feed(event: hid::HidEvent) {
    lock::deliver_boot_event(event);
}

/// Show the greeter and block until a user is logged in (click, or arrow
/// keys + Enter, then the password when the account has one).
pub fn run() {
    let info = fb::get_info();
    if info.width == 0 {
        return;
    }
    if crate::vfs::api::stat("/etc/lobster/needs-setup").is_some() {
        crate::apps::setup_wizard::start_interactive();
        crate::apps::setup_wizard::draw(&info);
        while crate::apps::setup_wizard::is_active() {
            let mut changed = false;
            while let Some(event) = hid::poll() {
                changed |= crate::apps::setup_wizard::handle_hid_event(event);
            }
            if changed && crate::apps::setup_wizard::is_active() {
                crate::apps::setup_wizard::draw(&info);
            }
            core::hint::spin_loop();
        }
    }
    lock::begin_boot_greeter();
    crate::println!("[greeter] waiting for login");
    while lock::is_active() {
        let mut changed = false;
        while let Some(event) = hid::poll() {
            changed = true;
            feed(event);
        }
        if changed || lock::take_redraw() {
            cursor::restore_software_cursor(&info);
            if lock::is_active() {
                lock::draw(&info);
            }
            cursor::draw_software_cursor(&info);
        }
        core::hint::spin_loop();
    }
    cursor::restore_software_cursor(&info);
    let (cx, cy) = input::cursor_pos();
    input::set_cursor_pos(cx, cy);
}
