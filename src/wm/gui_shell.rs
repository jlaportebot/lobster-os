//! GUI shell input — type shell commands into the Terminal window
//!
//! When the Terminal window is focused, keyboard characters are collected
//! in a [`LineBuffer`] (with backspace and echo). Enter runs the line
//! through the shell's command interpreter with the console mirror gate
//! open, so everything the command prints (built-ins, `println!` output and
//! EL0 program stdout) is fed through the UART mirror into the active
//! Terminal tab's VT screen.

use crate::shell::history::{self, Recall};
use crate::sync::spinlock::Spinlock;
use crate::wm::window;

/// Most input the Terminal holds before Enter, all pasted lines together: the
/// shell's line limit, so no line it accepts is too long to run.
const MAX_LINE: usize = crate::cmdline::MAX_CMD_LEN;
/// Set-1 scancode of Enter.
const SC_ENTER: u8 = 0x1C;
/// Set-1 scancode of Backspace.
const SC_BACKSPACE: u8 = 0x0E;
/// Set-1 scancodes of '=' and keypad '+' (font scale up).
const SC_FONT_UP: [u8; 2] = [0x0D, 0x4E];
/// Set-1 scancodes of '-' and keypad '-' (font scale down).
const SC_FONT_DOWN: [u8; 2] = [0x0C, 0x4A];
/// Set-1 scancode of 'C' (Ctrl+C cancels the line).
const SC_C: u8 = 0x2E;
/// Set-1 scancode of 'V' (Ctrl+Shift+V pastes into the command line).
const SC_V: u8 = 0x2F;
/// Set-1 scancode of 'L' (Ctrl+L clears the screen).
const SC_L: u8 = 0x26;
/// Erase the character before the cursor on a VT: back, blank, back.
const ERASE_LAST: &str = "\u{8} \u{8}";
/// Clear screen and home the cursor.
const CLEAR_SCREEN: &str = "\x1B[2J\x1B[H";

/// Whether a command line can hold `c`: printable ASCII only, which is what
/// the line editor, the VT and its font carry.
fn is_typable(c: char) -> bool {
    (' '..='~').contains(&c)
}

/// Why pasted or typed text was not added to the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteError {
    /// It does not all fit.
    TooLong,
    /// It holds this character, which a command line cannot.
    Unsupported(char),
}

impl core::fmt::Display for PasteError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TooLong => write!(f, "Line is full ({MAX_LINE} characters); nothing added"),
            Self::Unsupported(c) => write!(
                f,
                "Only ASCII works here: U+{:04X} refused, nothing added",
                u32::from(*c)
            ),
        }
    }
}

/// The input being typed: one command line, or several after a paste.
pub struct LineBuffer {
    bytes: [u8; MAX_LINE],
    len: usize,
}

impl LineBuffer {
    /// An empty line.
    pub const fn new() -> Self {
        Self {
            bytes: [0; MAX_LINE],
            len: 0,
        }
    }

    /// Append a printable ASCII character; false if the line is full or the
    /// character is not printable.
    pub fn push(&mut self, c: char) -> bool {
        if !is_typable(c) || self.len == MAX_LINE {
            return false;
        }
        self.bytes[self.len] = c as u8;
        self.len += 1;
        true
    }

    /// Append pasted text, line breaks included, and return what was added.
    /// Tabs become spaces.
    ///
    /// # Errors
    /// [`PasteError`], leaving the input untouched, when not all of the text
    /// can be held: a changed command must never be run.
    pub fn paste(&mut self, text: &str) -> Result<alloc::string::String, PasteError> {
        let added: alloc::string::String = text
            .replace("\r\n", "\n")
            .chars()
            .map(|c| match c {
                '\r' => '\n',
                '\t' => ' ',
                _ => c,
            })
            .collect();
        if let Some(bad) = added.chars().find(|&c| c != '\n' && !is_typable(c)) {
            return Err(PasteError::Unsupported(bad));
        }
        let end = self
            .len
            .checked_add(added.len())
            .filter(|&end| end <= MAX_LINE)
            .ok_or(PasteError::TooLong)?;
        self.bytes[self.len..end].copy_from_slice(added.as_bytes());
        self.len = end;
        Ok(added)
    }

    /// Remove and return the last character, if any.
    pub fn backspace(&mut self) -> Option<char> {
        self.len = self.len.checked_sub(1)?;
        Some(char::from(self.bytes[self.len]))
    }

    /// The text typed so far.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    /// Hand back the line and start a new one.
    pub fn take(&mut self) -> alloc::string::String {
        let line = alloc::string::String::from(self.as_str());
        self.len = 0;
        line
    }

    /// Discard the line.
    pub fn clear(&mut self) {
        self.len = 0;
    }
}

impl Default for LineBuffer {
    fn default() -> Self {
        Self::new()
    }
}

static LINE: Spinlock<LineBuffer> = Spinlock::new(LineBuffer::new());

/// Where the Terminal's keyboard is in the history.
static RECALL: Spinlock<Recall> = Spinlock::new(Recall::new());

/// Scancodes of the arrow keys that walk the history.
const SC_UP: u8 = 0x48;
const SC_DOWN: u8 = 0x50;

/// Whether Ctrl is held. The QEMU input device reports modifiers in its own
/// bit layout (ctrl is bit 1), which `usb::hid` would misread as Shift, so
/// ask the device directly when it is the active keyboard source.
fn ctrl_down() -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        if crate::drivers::qemu_input::is_present() {
            return crate::drivers::qemu_input::ctrl_held();
        }
    }
    crate::usb::hid::ctrl_held()
}

/// Whether the Terminal window currently owns keyboard input.
pub fn terminal_focused() -> bool {
    let fid = window::focused_id();
    fid != 0 && window::get_title(fid) == "Terminal"
}

/// Write text into the active Terminal tab through the UART mirror.
fn echo(text: &str) {
    crate::console::with_terminal_mirror(|| crate::drivers::uart::Uart10::puts(text));
}

/// A fresh prompt followed by what is already typed, as VT input. Every
/// prompt is drawn from this, so that what is on screen is what Enter runs.
pub fn prompt_with_line() -> alloc::string::String {
    let typed = current_line().replace('\n', "\r\n");
    alloc::format!("{}{typed}", crate::shell::gui_prompt())
}

/// Print [`prompt_with_line`] in the active Terminal tab.
pub fn show_prompt() {
    echo(&prompt_with_line());
}

/// Echo input text; a line break in it needs a carriage return on the VT.
fn echo_input(text: &str) {
    echo(&text.replace('\n', "\r\n"));
}

/// Run the typed lines in order and print the next prompt.
fn submit() {
    RECALL.lock().reset();
    let input = LINE.lock().take();
    echo("\r\n");
    let mut lines = input.lines().filter(|line| !line.is_empty());
    for line in lines.by_ref() {
        if !crate::console::with_terminal_mirror(|| crate::shell::execute_for_gui(line)) {
            break;
        }
    }
    if lines.next().is_some() {
        echo(crate::drivers::serial_input::REST_IGNORED);
    }
    if !crate::shell::foreground::holds_prompt() {
        show_prompt();
    }
}

/// Ctrl+C: abandon the typed line, then interrupt the foreground job (its
/// exit brings the prompt back) or, with no job, reprompt.
fn cancel_line() {
    echo("^C\r\n");
    RECALL.lock().reset();
    LINE.lock().clear();
    if crate::shell::foreground::is_active() {
        crate::shell::foreground::request_interrupt();
        return;
    }
    show_prompt();
}

/// Ctrl+L: clear the screen and redraw the prompt and the typed text.
fn clear_screen() {
    echo(CLEAR_SCREEN);
    show_prompt();
}

/// Insert the clipboard at the cursor, the end of the typed input. Nothing
/// runs until the user presses Enter (bracketed-paste behaviour). Returns
/// true if anything was pasted.
pub fn paste_into_line() -> bool {
    let Some(clip) = crate::wm::clipboard::text() else {
        return false;
    };
    let added = LINE.lock().paste(&clip);
    match added {
        Ok(text) => {
            echo_input(&text);
            !text.is_empty()
        }
        Err(err) => {
            refuse(err);
            false
        }
    }
}

/// Backspace: remove the last character and take it off the screen.
fn erase_last() {
    let mut line = LINE.lock();
    let Some(removed) = line.backspace() else {
        return;
    };
    let left = alloc::string::String::from(line.as_str());
    drop(line);
    let prompt_width = if left.contains('\n') {
        0
    } else {
        crate::shell::gui_prompt().chars().count()
    };
    let cols = crate::apps::terminal::columns();
    echo(&erase_echo(&left, removed, prompt_width, cols));
}

/// What takes `removed` off a VT `cols` wide, once `left` is what remains of
/// the input. `prompt_width` is the prompt before the last line of `left`: the
/// VT wraps long lines, and neither backspace nor cursor-up undoes a wrap.
fn erase_echo(
    left: &str,
    removed: char,
    prompt_width: usize,
    cols: usize,
) -> alloc::string::String {
    let last_line = left.rsplit('\n').next().unwrap_or(left);
    let width = prompt_width + last_line.len();
    if removed == '\n' {
        return cursor_up_to(width % cols);
    }
    if !(width + 1).is_multiple_of(cols) {
        return alloc::string::String::from(ERASE_LAST);
    }
    // The character sits at the end of the row above; blanking it wraps the
    // cursor forward again, so it moves up a second time.
    let up = cursor_up_to(cols - 1);
    alloc::format!("{up} {up}")
}

/// Move the VT cursor to `column` of the row above.
fn cursor_up_to(column: usize) -> alloc::string::String {
    // CSI 0 C still moves one column, so it is only sent for a real offset.
    if column == 0 {
        return alloc::string::String::from("\x1B[A\r");
    }
    alloc::format!("\x1B[A\r\x1B[{column}C")
}

/// Terminal-specific Ctrl combinations. Returns true if consumed.
fn handle_ctrl(scancode: u8) -> bool {
    if SC_FONT_UP.contains(&scancode) {
        crate::apps::terminal::font_scale_up();
    } else if SC_FONT_DOWN.contains(&scancode) {
        crate::apps::terminal::font_scale_down();
    } else if scancode == SC_C {
        cancel_line();
    } else if scancode == SC_L {
        clear_screen();
    } else if scancode == SC_V {
        // Ctrl+V and Ctrl+Shift+V. Consumed even when the paste is refused,
        // or the Terminal would paste, and report, a second time.
        paste_into_line();
    } else {
        return false;
    }
    true
}

/// Handle a keypress while the Terminal window is focused.
/// Returns true if the key was consumed (WM should not further dispatch).
pub fn handle_key(scancode: u8, ch: Option<char>) -> bool {
    if !terminal_focused() {
        return false;
    }
    if ctrl_down() {
        let shift = crate::usb::hid::shift_held();
        // Ctrl+Shift+C copies the typed line; plain Ctrl+C still cancels it.
        if shift && scancode == SC_C {
            crate::wm::clipboard::set_text(LINE.lock().as_str());
            return true;
        }
        if handle_ctrl(scancode) {
            return true;
        }
    }
    match scancode {
        SC_ENTER => submit(),
        SC_BACKSPACE => erase_last(),
        SC_UP => recall(true),
        SC_DOWN => recall(false),
        _ => return type_char(ch),
    }
    true
}

/// Replace the typed line with the one before or after it in the history.
fn recall(is_older: bool) {
    let typed = current_line();
    let Some(line) = history::step(&mut RECALL.lock(), is_older, &typed) else {
        return;
    };
    for _ in 0..typed.len() {
        erase_last();
    }
    // Pasted, not typed: a draft of several lines keeps its line breaks.
    let added = LINE.lock().paste(&line);
    match added {
        Ok(text) => echo_input(&text),
        Err(err) => refuse(err),
    }
}

/// Append a printable character to the line and echo it.
fn type_char(ch: Option<char>) -> bool {
    let Some(c) = ch else {
        return false;
    };
    if c.is_control() {
        return false;
    }
    let added = LINE.lock().push(c);
    if added {
        let mut buf = [0u8; 4];
        echo(c.encode_utf8(&mut buf));
    } else if is_typable(c) {
        refuse(PasteError::TooLong);
    } else {
        refuse(PasteError::Unsupported(c));
    }
    true
}

/// Tell the user why their text is not on the line.
fn refuse(err: PasteError) {
    crate::wm::notifications::error("Terminal", &alloc::format!("{err}"));
}

/// Replace the typed line, for tests of the code that redraws it.
#[cfg(all(test, feature = "std"))]
pub(crate) fn set_line_for_test(text: &str) {
    LINE.lock().clear();
    text.chars().for_each(|c| {
        LINE.lock().push(c);
    });
}

/// Current buffered line (for diagnostics).
pub fn current_line() -> alloc::string::String {
    alloc::string::String::from(LINE.lock().as_str())
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn push_and_take_roundtrip() {
        let mut line = LineBuffer::new();
        for c in "ls /sd".chars() {
            assert!(line.push(c));
        }
        assert_eq!(line.as_str(), "ls /sd");
        assert_eq!(line.take(), "ls /sd");
        assert_eq!(line.as_str(), "");
    }

    #[test]
    fn backspace_removes_last_and_reports_empty() {
        let mut line = LineBuffer::new();
        line.push('a');
        line.push('b');
        assert_eq!(line.backspace(), Some('b'));
        assert_eq!(line.as_str(), "a");
        assert_eq!(line.backspace(), Some('a'));
        assert_eq!(line.backspace(), None);
    }

    /// The characters and cursor of a VT after `output`.
    fn screen(output: &str) -> (alloc::string::String, usize, usize) {
        let mut vt = crate::terminal::screen::ScreenBuffer::new();
        let mut parser = crate::terminal::parser::Parser::new();
        output.bytes().for_each(|b| parser.feed(b, &mut vt));
        let text = vt.cells.iter().flatten().map(|cell| cell.ch).collect();
        (text, vt.cursor_row, vt.cursor_col)
    }

    #[test]
    fn erasing_over_wraps_and_line_breaks_leaves_no_trace() {
        const PROMPT: &str = "lobster:/# ";
        const COLS: usize = 80;
        let typed = |input: &str| alloc::format!("{PROMPT}{}", input.replace('\n', "\r\n"));
        // Wrapped lines, one that ends exactly at the last column, and breaks.
        let filled = "f".repeat(COLS - PROMPT.len());
        for start in [
            alloc::format!("echo {}\nx\n\n{}\ny", "w".repeat(90), "z".repeat(COLS)),
            alloc::format!("{filled}\n{}", "g".repeat(2 * COLS)),
        ] {
            let mut input = start;
            let mut output = typed(&input);
            while let Some(removed) = input.pop() {
                let width = if input.contains('\n') {
                    0
                } else {
                    PROMPT.len()
                };
                output += &erase_echo(&input, removed, width, COLS);
                assert_eq!(screen(&output), screen(&typed(&input)), "after {input:?}");
            }
        }
    }

    #[test]
    fn rejects_control_and_non_ascii_characters() {
        let mut line = LineBuffer::new();
        assert!(!line.push('\n'));
        assert!(!line.push('\u{7f}'));
        assert!(!line.push('é'));
        assert_eq!(line.as_str(), "");
    }

    #[test]
    fn full_line_refuses_more_input() {
        let mut line = LineBuffer::new();
        for _ in 0..MAX_LINE {
            assert!(line.push('x'));
        }
        assert!(!line.push('y'));
        assert_eq!(line.as_str().len(), MAX_LINE);
    }

    #[test]
    fn paste_keeps_typed_text_and_holds_line_breaks() {
        let mut line = LineBuffer::new();
        line.push('a');
        assert_eq!(line.paste("b\r\nc\td\n").as_deref(), Ok("b\nc d\n"));
        assert_eq!(line.as_str(), "ab\nc d\n");
    }

    #[test]
    fn a_paste_that_does_not_fit_changes_nothing() {
        let mut line = LineBuffer::new();
        line.push('a');
        let long = "x".repeat(MAX_LINE);
        assert_eq!(line.paste(&long), Err(PasteError::TooLong));
        assert_eq!(line.as_str(), "a");
    }

    #[test]
    fn a_paste_with_unsupported_characters_is_refused_whole() {
        let mut line = LineBuffer::new();
        for (text, bad) in [("rm /sd/caf\u{e9}", '\u{e9}'), ("ls \x1b[A", '\x1b')] {
            assert_eq!(line.paste(text), Err(PasteError::Unsupported(bad)));
            assert_eq!(line.as_str(), "");
        }
        assert!(!line.push('\u{e9}'));
    }

    #[test]
    fn clear_discards_the_line() {
        let mut line = LineBuffer::new();
        line.push('q');
        line.clear();
        assert_eq!(line.as_str(), "");
    }

    #[test]
    fn ctrl_c_during_a_job_discards_the_hidden_text() {
        let _guard = crate::test_support::serial_guard();
        assert!(crate::sched::foreground::foreground_start(4242));
        set_line_for_test("rm /sd/x");
        cancel_line();
        let left = current_line();
        crate::sched::foreground::foreground_reset();
        assert_eq!(left, "");
    }

    #[test]
    fn a_fresh_prompt_shows_what_enter_will_run() {
        let _guard = crate::test_support::serial_guard();
        set_line_for_test("ls /sd");
        crate::drivers::uart::fake::take_output();
        show_prompt();
        let shown = crate::drivers::uart::fake::take_output();
        LINE.lock().clear();
        assert!(shown.ends_with("# ls /sd"), "{shown:?}");
    }

    /// Paste `input` into an empty line, press Enter and return the output.
    fn submit_pasted(input: &str) -> alloc::string::String {
        LINE.lock().clear();
        assert!(LINE.lock().paste(input).is_ok());
        crate::drivers::uart::fake::take_output();
        submit();
        crate::drivers::uart::fake::take_output()
    }

    /// A line with more piped commands than the shell accepts.
    const REFUSED_LINE: &str = "x|x|x|x|x|x|x|x|x";

    #[test]
    fn a_refused_line_drops_the_rest_of_the_paste_a_failed_one_does_not() {
        let _guard = crate::test_support::serial_guard();
        let out = submit_pasted(&alloc::format!("{REFUSED_LINE}\necho MARK"));
        assert!(!out.contains("MARK"), "{out:?}");
        assert!(
            out.contains("rest of the pasted text was ignored"),
            "{out:?}"
        );
        let out = submit_pasted("no-such-command\necho MARK");
        assert!(out.contains("MARK"), "{out:?}");
    }

    #[test]
    fn a_refused_serial_command_drops_what_is_waiting() {
        let _guard = crate::test_support::serial_guard();
        let wire = alloc::format!("{REFUSED_LINE}\necho MARK\n");
        crate::drivers::uart::fake::set_input(wire.as_bytes());
        crate::drivers::uart::fake::take_output();
        for _ in 0..3 {
            crate::shell::poll();
        }
        let out = crate::drivers::uart::fake::take_output();
        assert!(out.contains("too many piped commands"), "{out:?}");
        assert!(!out.contains("\nMARK"), "{out:?}");
    }

    #[test]
    fn a_refused_paste_key_is_consumed() {
        let _guard = crate::test_support::serial_guard();
        LINE.lock().clear();
        crate::wm::clipboard::set_text("caf\u{e9}");
        let before = crate::wm::notifications::total_posted();
        assert!(handle_ctrl(SC_V), "or the Terminal pastes it again");
        assert_eq!(crate::wm::notifications::total_posted(), before + 1);
    }

    #[test]
    fn a_command_that_reads_the_keyboard_is_refused_in_the_terminal() {
        let _guard = crate::test_support::serial_guard();
        for command in ["vi x", "ed x", "nano x", "code x", "tee x"] {
            // Ends the read, should a command get that far.
            crate::drivers::uart::fake::set_input(b".\n");
            let out = submit_pasted(&alloc::format!("{command}\necho MARK"));
            assert!(out.contains("edit FILE"), "{command}: {out:?}");
            assert!(!out.contains("MARK"), "{command}: {out:?}");
        }
        crate::drivers::uart::fake::set_input(b"");
    }

    #[test]
    fn tee_takes_its_input_from_a_pipe_in_the_terminal() {
        let _guard = crate::test_support::serial_guard();
        let out = submit_pasted("echo piped | tee /tmp/tee-test\necho MARK");
        assert!(out.contains("piped"), "{out:?}");
        assert!(!out.contains("serial console"), "{out:?}");
        assert!(out.contains("MARK"), "{out:?}");
    }

    #[test]
    fn a_blocking_read_refuses_to_wait_for_the_terminal() {
        let _guard = crate::test_support::serial_guard();
        crate::shell::foreground::set_gui_executing(true);
        let read = crate::drivers::serial_input::read_line_blocking(&mut [0; 8]);
        crate::shell::foreground::set_gui_executing(false);
        assert_eq!(read, None);
    }

    #[test]
    fn up_recalls_what_ran_in_the_terminal_but_not_a_refused_line() {
        let _guard = crate::test_support::serial_guard();
        history::clear_for_test();
        submit_pasted("echo one");
        submit_pasted("vi x");
        recall(true);
        let recalled = current_line();
        recall(false);
        let back = current_line();
        assert_eq!((recalled.as_str(), back.as_str()), ("echo one", ""));
    }

    #[test]
    fn the_up_arrow_on_the_serial_console_runs_the_line_again() {
        let _guard = crate::test_support::serial_guard();
        history::clear_for_test();
        LINE.lock().clear();
        for wire in [&b"echo again\n"[..], b"\x1b[A\n"] {
            crate::drivers::uart::fake::set_input(wire);
            crate::drivers::uart::fake::take_output();
            crate::shell::poll();
        }
        let out = crate::drivers::uart::fake::take_output();
        assert!(out.contains("again\r\n"), "{out:?}");
        assert_eq!(history::entries(), ["echo again"]);
    }

    #[test]
    fn a_password_command_is_refused_in_the_terminal() {
        let _guard = crate::test_support::serial_guard();
        for command in ["su", "login root", "passwd"] {
            crate::drivers::uart::fake::set_input(b"pw\npw\n");
            let out = submit_pasted(&alloc::format!("{command}\necho MARK"));
            assert!(out.contains("serial console"), "{command}: {out:?}");
            assert!(!out.contains("MARK"), "{command}: {out:?}");
        }
        crate::drivers::uart::fake::set_input(b"");
    }

    #[test]
    fn bare_python_is_refused_in_the_terminal() {
        let _guard = crate::test_support::serial_guard();
        for command in ["python", "python3"] {
            let out = submit_pasted(&alloc::format!("{command}\necho MARK"));
            assert!(out.contains("serial console"), "{command}: {out:?}");
            assert!(!out.contains("MARK"), "{command}: {out:?}");
        }
    }

    #[test]
    fn a_program_started_in_the_terminal_has_no_keyboard() {
        let _guard = crate::test_support::serial_guard();
        use crate::shell::foreground;
        assert!(!foreground::started_in_terminal(7));
        foreground::set_gui_executing(true);
        let is_refused = foreground::started_in_terminal(7);
        foreground::set_gui_executing(false);
        assert!(is_refused);
    }

    #[test]
    fn up_then_down_gives_back_a_draft_of_several_lines() {
        let _guard = crate::test_support::serial_guard();
        history::clear_for_test();
        submit_pasted("echo one");
        assert!(LINE.lock().paste("ls /tmp\nrm -r x").is_ok());
        recall(true);
        assert_eq!(current_line(), "echo one");
        recall(false);
        assert_eq!(current_line(), "ls /tmp\nrm -r x");
        LINE.lock().clear();
    }

    #[test]
    fn up_and_down_leave_a_cut_serial_line_refused() {
        let _guard = crate::test_support::serial_guard();
        history::clear_for_test();
        submit_pasted("echo one");
        let mut long = b"echo ".to_vec();
        long.resize(crate::cmdline::MAX_CMD_LEN + 1, b'x');
        for line in [long, b"echo caf\xc3\xa9".to_vec()] {
            let wire = [line.as_slice(), b"\x1b[A\x1b[B\n"].concat();
            crate::drivers::uart::fake::set_input(&wire);
            crate::drivers::uart::fake::take_output();
            for _ in 0..3 {
                crate::shell::poll();
            }
            let out = crate::drivers::uart::fake::take_output();
            assert!(!out.contains("echo one"), "{out:?}");
            assert!(!out.contains("\nxx") && !out.contains("\ncaf"), "{out:?}");
        }
        assert_eq!(history::entries(), ["echo one"]);
    }
}
