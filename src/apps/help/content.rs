//! Help window content: the list of topics and the static text blocks each
//! topic shows.
//!
//! All text is static data. The "Apps" topic is the single exception: its
//! entries are generated from the start menu [`APPS`] catalog at runtime so
//! the list can never drift out of sync with the installed apps.

use crate::wm::shortcuts;
use crate::wm::start_menu::APPS;

/// One renderable block of a help topic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    /// A section heading.
    Heading(&'static str),
    /// A wrapped paragraph of body text.
    Paragraph(&'static str),
    /// A bulleted list item.
    Bullet(&'static str),
    /// A keyboard shortcut: the displayed chord and what it does.
    KeyRow {
        /// Display label, e.g. `"Super+Up"`.
        keys: &'static str,
        /// Set-1 scancode of the primary key.
        scancode: u8,
        /// Whether the Super modifier is held.
        super_held: bool,
        /// Whether the Alt modifier is held.
        alt_held: bool,
        /// What the shortcut does.
        action: &'static str,
    },
    /// A shell command: the name and a short description.
    CommandRow {
        command: &'static str,
        description: &'static str,
    },
}

/// One help topic shown in the sidebar.
#[derive(Clone, Copy, Debug)]
pub struct Topic {
    pub title: &'static str,
    pub blocks: &'static [Block],
}

/// Keyboard shortcuts documented by the Help window. Every chord must match a
/// combination [`shortcuts::lookup`] handles, so the documented keys can
/// never drift from what the window manager implements.
pub const KEY_ROWS: &[Block] = &[
    Block::KeyRow {
        keys: "Super+Up",
        scancode: shortcuts::SC_UP,
        super_held: true,
        alt_held: false,
        action: "Maximise the focused window",
    },
    Block::KeyRow {
        keys: "Super+Down",
        scancode: shortcuts::SC_DOWN,
        super_held: true,
        alt_held: false,
        action: "Minimise the focused window",
    },
    Block::KeyRow {
        keys: "Super+Left",
        scancode: shortcuts::SC_LEFT,
        super_held: true,
        alt_held: false,
        action: "Snap the focused window to the left half",
    },
    Block::KeyRow {
        keys: "Super+Right",
        scancode: shortcuts::SC_RIGHT,
        super_held: true,
        alt_held: false,
        action: "Snap the focused window to the right half",
    },
    Block::KeyRow {
        keys: "Super+D",
        scancode: shortcuts::SC_D,
        super_held: true,
        alt_held: false,
        action: "Show the desktop (minimise all windows)",
    },
    Block::KeyRow {
        keys: "Alt+F4",
        scancode: shortcuts::SC_F4,
        super_held: false,
        alt_held: true,
        action: "Close the focused window",
    },
    Block::KeyRow {
        keys: "Super+Alt+1..4",
        scancode: shortcuts::SC_DIGIT_1,
        super_held: true,
        alt_held: true,
        action: "Switch to workspaces 1-4",
    },
];

/// Shell commands documented by the Help window. Each name is a command the
/// shell's dispatcher accepts (see [`crate::shell::is_command`]).
pub const COMMAND_ROWS: &[Block] = &[
    Block::CommandRow {
        command: "help",
        description: "Show the shell's own help message",
    },
    Block::CommandRow {
        command: "clear",
        description: "Clear the terminal screen",
    },
    Block::CommandRow {
        command: "uptime",
        description: "Show how long the system has been running",
    },
    Block::CommandRow {
        command: "mem",
        description: "Show memory usage",
    },
    Block::CommandRow {
        command: "ps",
        description: "List running processes",
    },
    Block::CommandRow {
        command: "kill",
        description: "Send a signal to a process",
    },
    Block::CommandRow {
        command: "echo",
        description: "Print text to the console",
    },
    Block::CommandRow {
        command: "version",
        description: "Show the OS version",
    },
    Block::CommandRow {
        command: "cpu",
        description: "Show CPU information",
    },
    Block::CommandRow {
        command: "timer",
        description: "Show timer information",
    },
    Block::CommandRow {
        command: "test",
        description: "Run a built-in self-test",
    },
    Block::CommandRow {
        command: "theme",
        description: "Show or switch the desktop theme",
    },
    Block::CommandRow {
        command: "dmesg",
        description: "Show the kernel ring buffer",
    },
    Block::CommandRow {
        command: "frames",
        description: "Show frame allocator statistics",
    },
    Block::CommandRow {
        command: "aspace",
        description: "Show address space information",
    },
    Block::CommandRow {
        command: "wallpaper",
        description: "Show or set the desktop wallpaper",
    },
    Block::CommandRow {
        command: "wmconfig",
        description: "Window manager configuration",
    },
    Block::CommandRow {
        command: "reboot",
        description: "Restart the computer",
    },
    Block::CommandRow {
        command: "halt",
        description: "Shut down the computer",
    },
];

/// Short description shown next to each start menu app name.
fn app_description(name: &str) -> &'static str {
    match name {
        "Terminal" => "Command-line shell and tools.",
        "Files" => "Browse folders, copy files and manage the Desktop.",
        "Editor" => "Text editor for notes and code.",
        "Calculator" => "Calculator for sums and conversions.",
        "Task Manager" => "View and manage running processes.",
        "Settings" => "Preferences, display, themes and users.",
        "Network" => "WiFi and network settings.",
        "App Store" => "Browse and install packages.",
        "Images" => "View pictures and photos.",
        "Browser" => "Web browser.",
        "Notes" => "Quick memos and text notes.",
        "About" => "System information and version.",
        "Help" => "This user guide.",
        _ => "An installed application.",
    }
}

/// Blocks for the Apps topic, generated from the start menu `APPS` catalog
/// so the list can never drift out of sync with the installed apps. The
/// returned slice is leaked once and lives for the rest of the session.
pub fn app_blocks() -> &'static [Block] {
    // SAFETY: single UI thread; the cache is written once and only read
    // afterwards, and the leaked allocation lives for the session.
    static mut CACHE: Option<&'static [Block]> = None;
    unsafe {
        if let Some(cached) = CACHE {
            return cached;
        }
        let mut blocks: alloc::vec::Vec<Block> = alloc::vec![
            Block::Heading("Installed applications"),
            Block::Paragraph("Open these from the start menu. One entry per app:"),
        ];
        for app in APPS.iter() {
            let desc = app_description(app.name);
            let line = alloc::format!("{}: {}", app.name, desc);
            blocks.push(Block::Paragraph(alloc::boxed::Box::leak(
                line.into_boxed_str(),
            )));
        }
        let slice = alloc::boxed::Box::leak(blocks.into_boxed_slice());
        CACHE = Some(slice);
        CACHE.unwrap()
    }
}

macro_rules! topic {
    ($title:expr, $blocks:expr) => {
        Topic {
            title: $title,
            blocks: $blocks,
        }
    };
}

static GETTING_STARTED_BLOCKS: &[Block] = &[
    Block::Heading("Getting started"),
    Block::Paragraph(
        "LobsterOS is a bare-metal desktop operating system for the Raspberry \
         Pi 5, written in Rust. It boots straight to a graphical desktop \
         with a wallpaper, a top panel (clock and task list) and overlapping \
         windows you can move, resize and close.",
    ),
    Block::Paragraph(
        "The start menu (Super or the start button) lists every installed \
         app. Type to search, use the arrow keys to pick one, and press \
         Enter to open it.",
    ),
    Block::Paragraph(
        "Open Files from the start menu to browse your files. It opens your \
         Home folder; the Desktop folder holds items shown on the desktop, \
         and the sidebar gives quick access to Home, Desktop, Documents, \
         Downloads, Disk (/sd), Shared (/share) and Trash.",
    ),
    Block::Paragraph(
        "Open the Terminal to run shell commands such as `help`, `version`, \
         `ps` or `reboot`. This Help app itself is also available from the \
         start menu as \"Help\".",
    ),
];

static WINDOWS_BLOCKS: &[Block] = &[
    Block::Heading("Windows and desktop"),
    Block::Paragraph(
        "Drag a window's title bar to move it. Drag a border or corner to \
         resize it. Click the close button, or press Alt+F4, to close the \
         focused window.",
    ),
    Block::Paragraph(
        "The panel along the top shows the clock and a task list of open \
         windows. Click a task to switch to that window.",
    ),
    Block::Paragraph(
        "Hold Alt and press Tab to cycle the focus through open windows \
         (Alt+Tab). Release Alt to activate the selected window.",
    ),
    Block::Paragraph(
        "The desktop has four workspaces. Press Super+Alt+1..4 to switch \
         to one, and Super+Left/Right/Up/Down to snap, maximise or \
         minimise the focused window.",
    ),
];

static KEYBOARD_BLOCKS: &[Block] = &[
    Block::Heading("Keyboard shortcuts"),
    Block::Paragraph(
        "The table below lists every window-manager shortcut documented in \
        this guide. Each chord is checked against the window manager's own \
        mapping, so the documented keys always match what the system does.",
    ),
    Block::Bullet("Key rows are shown as they are pressed, e.g. \"Super+Up\"."),
];

static FILES_BLOCKS: &[Block] = &[
    Block::Heading("Files"),
    Block::Paragraph(
        "Files opens your Home folder. Use the sidebar to jump to Home, \
         Desktop, Documents, Downloads, Disk (/sd), Shared (/share) or \
         Trash, or double-click a folder to descend into it.",
    ),
    Block::Paragraph(
        "Click to select a file or folder, Shift+click to extend the \
         selection, and drag to select several items at once.",
    ),
    Block::Paragraph(
        "Use Copy and Cut then Paste to move or duplicate items between \
         folders.",
    ),
    Block::Paragraph(
        "Drag items to Trash to delete them, then open Trash to restore or \
         empty them. Choose Properties from an item's menu to see its size, \
         type and location.",
    ),
    Block::Paragraph(
        "Shared (/share) is the folder shared with the host when it is \
         available; files placed there show up on both sides.",
    ),
];

static TERMINAL_BLOCKS: &[Block] = &[
    Block::Heading("Terminal and shell"),
    Block::Paragraph(
        "Open the Terminal from the start menu to run shell commands. Type a \
        command and press Enter to run it; press Ctrl+C to interrupt a \
        running command.",
    ),
    Block::Paragraph("Run `help` (or `?`) to see the shell's own command list. The table "),
    Block::Paragraph("below shows the most useful commands; each one is checked against "),
    Block::Paragraph("the shell's dispatcher so this guide can never list a command that "),
    Block::Paragraph("does not exist."),
];

static SETTINGS_BLOCKS: &[Block] = &[
    Block::Heading("Settings, display and themes"),
    Block::Paragraph(
        "Open Settings from the start menu to change appearance, display, \
        wallpaper, theme and user accounts.",
    ),
    Block::Paragraph(
        "Appearance sets the text size and accent colour. Display picks the \
        screen resolution. Wallpaper chooses the desktop background, and \
        Theme switches between the dark and light themes.",
    ),
];

static TROUBLESHOOTING_BLOCKS: &[Block] = &[
    Block::Heading("Troubleshooting"),
    Block::Paragraph(
        "If the desktop feels slow, close unused windows and check the Task \
        Manager (from the start menu) to see what is using the CPU.",
    ),
    Block::Paragraph(
        "If an application is not responding, close its window with Alt+F4 \
        or press Ctrl+C in the Terminal to interrupt the running command.",
    ),
    Block::Paragraph(
        "If something is seriously wrong, run `reboot` in the Terminal or \
        choose Restart to reboot the computer.",
    ),
];

static ABOUT_BLOCKS: &[Block] = &[
    Block::Heading("About LobsterOS"),
    Block::Paragraph("LobsterOS v0.2.0 — a bare-metal Rust OS for the Raspberry Pi 5 (BCM2712)."),
    Block::Paragraph(
        "The kernel prints the version and target at boot, and the shell's \
        `version` command reports the same string.",
    ),
    Block::Paragraph("Source and issue tracker: github.com/jlaportebot/LobsterOS"),
];

/// Empty topic used when nothing is selected (defensive; never happens in
/// practice because `topics()` is never empty).
pub const EMPTY_TOPIC: Topic = Topic {
    title: "Help",
    blocks: &[],
};

/// Every help topic in sidebar order. The Apps topic's blocks are generated
/// from the start menu catalog at runtime.
pub fn topics() -> &'static [Topic] {
    // SAFETY: single UI thread; the list is built once, leaked, and only
    // read afterwards. It lives for the rest of the session.
    static mut CACHE: Option<&'static [Topic]> = None;
    unsafe {
        if let Some(cached) = CACHE {
            return cached;
        }
        let list: alloc::vec::Vec<Topic> = alloc::vec![
            topic!("Getting started", GETTING_STARTED_BLOCKS),
            topic!("Windows and desktop", WINDOWS_BLOCKS),
            topic!("Keyboard shortcuts", KEYBOARD_BLOCKS),
            topic!("Applications", app_blocks()),
            topic!("Files", FILES_BLOCKS),
            topic!("Terminal and shell", TERMINAL_BLOCKS),
            topic!("Settings, display and themes", SETTINGS_BLOCKS),
            topic!("Troubleshooting", TROUBLESHOOTING_BLOCKS),
            topic!("About", ABOUT_BLOCKS),
        ];
        let slice = alloc::boxed::Box::leak(list.into_boxed_slice());
        CACHE = Some(slice);
        CACHE.unwrap()
    }
}

/// Number of help topics.
pub fn topic_count() -> usize {
    topics().len()
}

/// The topic at `index`, or `None` when out of range.
pub fn topic_at(index: usize) -> Option<&'static Topic> {
    topics().get(index)
}
