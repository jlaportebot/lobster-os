//! Help window content: the list of topics and the static text blocks each
//! topic shows.
//!
//! Each topic's `blocks` is a list of block slices rendered in order. The
//! topic title is drawn once by the window header, so topic content does
//! not repeat it as a Heading block.
//!
//! All text is static data. The "Applications" topic is the single
//! exception: its entries are generated from the start menu [`APPS`]
//! catalog at runtime so the list can never drift out of sync with the
//! installed apps.

use alloc::boxed::Box;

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
///
/// `blocks` is a list of block slices; the renderer iterates each slice in
/// order. The total block count is the sum of every slice's length.
#[derive(Clone, Copy, Debug)]
pub struct Topic {
    pub title: &'static str,
    pub blocks: &'static [&'static [Block]],
}

/// Total number of blocks across all of a topic's slices.
#[must_use]
pub fn block_count(topic: &Topic) -> usize {
    topic.blocks.iter().map(|slice| slice.len()).sum()
}

/// Keyboard shortcuts documented by the Help window. Every chord must match
/// a combination [`shortcuts::lookup`] handles, so the documented keys can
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

/// Blocks for the Applications topic, generated from the start menu `APPS`
/// catalog at runtime so the list can never drift out of sync with the
/// installed apps. The returned slice is leaked once and lives for the
/// rest of the session.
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

static GETTING_STARTED_BLOCKS: &[Block] = &[
    Block::Paragraph(
        "LobsterOS is a bare-metal desktop operating system for the Raspberry \
         Pi 5, written in Rust. It boots straight to a graphical desktop \
         with a wallpaper, a top panel and overlapping windows.",
    ),
    Block::Paragraph(
        "The start menu (Super or the start button) lists every installed \
         app. Type to search, use the arrow keys to pick one, and press \
         Enter to open it.",
    ),
    Block::Paragraph(
        "Open Files to browse your files, or the Terminal to run shell \
         commands such as `help`, `version`, `ps` or `reboot`.",
    ),
    Block::Paragraph("This Help app is also available from the start menu as \"Help\"."),
];

static WINDOWS_BLOCKS: &[Block] = &[
    Block::Paragraph(
        "Drag a window's title bar to move it, or a border or corner to \
         resize it. Click the close button, or press Alt+F4, to close the \
         focused window.",
    ),
    Block::Paragraph(
        "The top panel shows the clock and a task list; click a task to \
         switch to that window.",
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

static KEYBOARD_INTRO_BLOCKS: &[Block] = &[
    Block::Paragraph(
        "Hold Super and press the listed key to perform each window-manager \
         action.",
    ),
    Block::Paragraph(
        "Each chord is checked against the window manager's own mapping, so \
         the documented keys always match what the system does.",
    ),
    Block::Paragraph("Use Alt+Tab to cycle the focus through open windows."),
    Block::Bullet("Key rows are shown as they are pressed, e.g. \"Super+Up\"."),
    Block::Paragraph("Release Alt to activate the selected window."),
];

static FILES_BLOCKS: &[Block] = &[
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

static TERMINAL_INTRO_BLOCKS: &[Block] = &[
    Block::Paragraph(
        "Open the Terminal from the start menu to run shell commands. Type a \
         command and press Enter to run it; press Ctrl+C to interrupt a \
         running command.",
    ),
    Block::Paragraph("Run `help` (or `?`) to see the shell's own command list."),
    Block::Paragraph(
        "The table below lists useful commands; each one is checked against \
         the shell's dispatcher so this guide never lists a command that \
         does not exist.",
    ),
    Block::Paragraph("Command rows show the command name and a short description."),
];

static SETTINGS_BLOCKS: &[Block] = &[
    Block::Paragraph(
        "Open Settings to change appearance, display, wallpaper, theme and \
         user accounts.",
    ),
    Block::Paragraph(
        "Appearance sets text size and accent colour. Display picks the \
         screen resolution.",
    ),
    Block::Paragraph(
        "Wallpaper chooses the desktop background, and Theme switches \
         between the dark and light themes.",
    ),
];

static TROUBLESHOOTING_BLOCKS: &[Block] = &[
    Block::Paragraph(
        "If the desktop feels slow, close unused windows and check the Task \
        Manager to see what is using the CPU.",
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
    Block::Paragraph("LobsterOS v0.2.0 — a bare-metal Rust OS for the Raspberry Pi 5 (BCM2712)."),
    Block::Paragraph(
        "The kernel prints the version and target at boot, and the shell's \
        `version` command reports the same string.",
    ),
    Block::Paragraph("Source and issue tracker: github.com/jlaportebot/LobsterOS"),
];

/// Leak an array of block-slice references as a `&'static [&'static [Block]]`,
/// so a topic's `blocks` field points to memory that lives for the session.
fn leak_slice<const N: usize>(slices: [&'static [Block]; N]) -> &'static [&'static [Block]] {
    Box::leak(
        slices
            .into_iter()
            .collect::<alloc::vec::Vec<_>>()
            .into_boxed_slice(),
    )
}

/// Empty topic used when nothing is selected (defensive; never happens in
/// practice because `topics()` is never empty).
pub const EMPTY_TOPIC: Topic = Topic {
    title: "Help",
    blocks: &[],
};

/// Every help topic in sidebar order. The Applications topic's blocks are
/// generated from the start menu catalog at runtime.
pub fn topics() -> &'static [Topic] {
    // SAFETY: single UI thread; the list is built once, leaked, and only
    // read afterwards. It lives for the rest of the session.
    static mut CACHE: Option<&'static [Topic]> = None;
    unsafe {
        if let Some(cached) = CACHE {
            return cached;
        }
        let list: alloc::vec::Vec<Topic> = alloc::vec![
            getting_started_topic(),
            windows_desktop_topic(),
            keyboard_shortcuts_topic(),
            applications_topic(),
            files_topic(),
            terminal_shell_topic(),
            settings_topic(),
            troubleshooting_topic(),
            about_topic(),
        ];
        let slice = Box::leak(list.into_boxed_slice());
        CACHE = Some(slice);
        CACHE.unwrap()
    }
}

fn getting_started_topic() -> Topic {
    Topic {
        title: "Getting started",
        blocks: leak_slice([&GETTING_STARTED_BLOCKS]),
    }
}

fn windows_desktop_topic() -> Topic {
    Topic {
        title: "Windows and desktop",
        blocks: leak_slice([&WINDOWS_BLOCKS]),
    }
}

fn keyboard_shortcuts_topic() -> Topic {
    Topic {
        title: "Keyboard shortcuts",
        blocks: leak_slice([&KEYBOARD_INTRO_BLOCKS, KEY_ROWS]),
    }
}

fn applications_topic() -> Topic {
    Topic {
        title: "Applications",
        blocks: leak_slice([&APP_INTRO_BLOCKS, app_blocks()]),
    }
}

fn files_topic() -> Topic {
    Topic {
        title: "Files",
        blocks: leak_slice([&FILES_BLOCKS]),
    }
}

fn terminal_shell_topic() -> Topic {
    Topic {
        title: "Terminal and shell",
        blocks: leak_slice([&TERMINAL_INTRO_BLOCKS, COMMAND_ROWS]),
    }
}

fn settings_topic() -> Topic {
    Topic {
        title: "Settings, display and themes",
        blocks: leak_slice([&SETTINGS_BLOCKS]),
    }
}

fn troubleshooting_topic() -> Topic {
    Topic {
        title: "Troubleshooting",
        blocks: leak_slice([&TROUBLESHOOTING_BLOCKS]),
    }
}

fn about_topic() -> Topic {
    Topic {
        title: "About",
        blocks: leak_slice([&ABOUT_BLOCKS]),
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

/// Introduction block for the Applications topic.
static APP_INTRO_BLOCKS: &[Block] = &[Block::Paragraph(
    "Open these from the start menu. One entry per installed app:",
)];
