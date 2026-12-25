//! The limits of one shell command line and the code that reads it.
//!
//! Every stage from the keyboard to the builtin either carries a line whole
//! or refuses it with a [`LineError`]: a command that was cut short can
//! delete another file or lose its redirect, so nothing is ever truncated.

use alloc::string::String;
use alloc::vec::Vec;

/// Longest command line in bytes, as typed and after variable expansion.
/// The serial console, the Terminal window and the shell share it.
pub const MAX_CMD_LEN: usize = 1024;
/// Most arguments of one command, its name included.
pub const MAX_ARGS: usize = 32;
/// Most `|`-separated commands on one line.
pub const MAX_PIPELINE: usize = 8;

/// Why a line is refused. Nothing on a refused line runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineError {
    /// The line needs this many bytes.
    TooLong(usize),
    /// A command has this many arguments.
    TooManyArgs(usize),
    /// The line has this many piped commands.
    TooManyStages(usize),
    /// Text is glued to a closing quote, which the shell cannot join.
    TextAfterQuote,
    /// The console sent a byte the line editor cannot hold.
    NotAscii,
}

impl core::fmt::Display for LineError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TooLong(len) => {
                write!(f, "command too long ({len} bytes, limit {MAX_CMD_LEN})")
            }
            Self::TooManyArgs(count) => {
                write!(f, "too many arguments ({count}, limit {MAX_ARGS})")
            }
            Self::TooManyStages(count) => {
                write!(f, "too many piped commands ({count}, limit {MAX_PIPELINE})")
            }
            Self::TextAfterQuote => f.write_str("unsupported text after a closing quote"),
            Self::NotAscii => f.write_str("non-ASCII input is not supported; command not run"),
        }
    }
}

/// Expand `$NAME`, `${NAME}`, `$?` and `$$` with `lookup`; unknown names
/// expand to nothing and a `$` that names nothing stays.
///
/// # Errors
/// [`LineError::TooLong`] when the result exceeds [`MAX_CMD_LEN`].
pub fn expand_vars(
    input: &str,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<String, LineError> {
    let mut out = String::new();
    let mut rest = input;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let (name, used) = var_reference(after);
        match name {
            Some(name) => out.push_str(&lookup(name).unwrap_or_default()),
            None => out.push('$'),
        }
        rest = &after[used..];
    }
    out.push_str(rest);
    if out.len() > MAX_CMD_LEN {
        return Err(LineError::TooLong(out.len()));
    }
    Ok(out)
}

/// The variable named right after a `$` and how many bytes the name takes.
fn var_reference(after: &str) -> (Option<&str>, usize) {
    if after.starts_with(['?', '$']) {
        return (Some(&after[..1]), 1);
    }
    if let Some(braced) = after.strip_prefix('{') {
        return match braced.find('}') {
            Some(end) => (Some(&braced[..end]), end + "{}".len()),
            None => (None, 0),
        };
    }
    let end = after
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(after.len());
    ((end > 0).then(|| &after[..end]), end)
}

/// Where a command's output goes or its input comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Redirect<'a> {
    /// The console or the pipe.
    #[default]
    None,
    /// `> path`
    Write(&'a str),
    /// `>> path`
    Append(&'a str),
    /// `< path`
    Read(&'a str),
}

/// One command of a pipeline.
#[derive(Debug, Clone, Copy)]
pub struct Stage<'a> {
    /// The command name and its arguments; only the first `argc` count.
    pub args: [&'a str; MAX_ARGS],
    /// Number of arguments.
    pub argc: usize,
    /// Output redirection.
    pub stdout: Redirect<'a>,
    /// Input redirection.
    pub stdin: Redirect<'a>,
}

/// A word of the line, or the `|` between two commands.
#[derive(Debug, Clone, Copy)]
enum Token<'a> {
    /// The text and whether it was quoted (then it is never an operator).
    Word(&'a str, bool),
    Pipe,
}

/// Split into words and pipes. A quote opens only at the start of a word;
/// inside one it is an ordinary character.
fn tokenize(line: &str) -> Result<Vec<Token<'_>>, LineError> {
    let mut tokens = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() {
        let (token, used) = next_token(rest)?;
        tokens.push(token);
        rest = rest[used..].trim_start();
    }
    Ok(tokens)
}

/// The token at the start of `rest` and the bytes it takes.
fn next_token(rest: &str) -> Result<(Token<'_>, usize), LineError> {
    let ends_word = |c: char| c.is_ascii_whitespace() || c == '|';
    if rest.starts_with('|') {
        return Ok((Token::Pipe, 1));
    }
    let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
        let end = rest.find(ends_word).unwrap_or(rest.len());
        return Ok((Token::Word(&rest[..end], false), end));
    };
    let inner = &rest[1..];
    let Some(end) = inner.find(quote) else {
        return Ok((Token::Word(inner, true), rest.len()));
    };
    let used = end + "\"\"".len();
    if rest[used..].chars().next().is_some_and(|c| !ends_word(c)) {
        return Err(LineError::TextAfterQuote);
    }
    Ok((Token::Word(&inner[..end], true), used))
}

/// The redirection an unquoted operator word starts.
fn redirect_to<'a>(operator: &str, path: &'a str) -> Option<Redirect<'a>> {
    match operator {
        ">" => Some(Redirect::Write(path)),
        ">>" => Some(Redirect::Append(path)),
        "<" => Some(Redirect::Read(path)),
        _ => None,
    }
}

/// Build one command from the words between two pipes.
fn parse_stage<'a>(words: &[Token<'a>]) -> Result<Stage<'a>, LineError> {
    let mut args = Vec::new();
    let (mut stdout, mut stdin) = (Redirect::None, Redirect::None);
    let mut words = words.iter().filter_map(|token| match token {
        Token::Word(text, quoted) => Some((*text, *quoted)),
        Token::Pipe => None,
    });
    while let Some((text, quoted)) = words.next() {
        let is_operator = !quoted && redirect_to(text, "").is_some();
        let target = is_operator.then(|| words.next()).flatten();
        match target.and_then(|(path, _)| redirect_to(text, path)) {
            Some(Redirect::Read(path)) => stdin = Redirect::Read(path),
            Some(redirect) => stdout = redirect,
            None => args.push(text),
        }
    }
    if args.len() > MAX_ARGS {
        return Err(LineError::TooManyArgs(args.len()));
    }
    let mut stage = Stage {
        args: [""; MAX_ARGS],
        argc: args.len(),
        stdout,
        stdin,
    };
    stage.args[..args.len()].copy_from_slice(&args);
    Ok(stage)
}

/// Parse a whole expanded line, so that a fault anywhere on it is found
/// before its first command runs. Empty commands are left out.
///
/// # Errors
/// Any [`LineError`] but `TooLong`.
pub fn parse_pipeline(line: &str) -> Result<Vec<Stage<'_>>, LineError> {
    let tokens = tokenize(line)?;
    let commands: Vec<&[Token<'_>]> = tokens
        .split(|token| matches!(token, Token::Pipe))
        .filter(|words| !words.is_empty())
        .collect();
    if commands.len() > MAX_PIPELINE {
        return Err(LineError::TooManyStages(commands.len()));
    }
    commands.into_iter().map(parse_stage).collect()
}

/// A console line being assembled byte by byte. Bytes past the limit are
/// counted, not kept, so the whole line is refused at Enter.
pub struct SerialLine {
    bytes: [u8; MAX_CMD_LEN],
    len: usize,
    excess: usize,
    /// A byte of the line was not ASCII.
    not_ascii: bool,
}

impl SerialLine {
    /// An empty line.
    pub const fn new() -> Self {
        Self {
            bytes: [0; MAX_CMD_LEN],
            len: 0,
            excess: 0,
            not_ascii: false,
        }
    }

    /// Add a byte; false when the line is full and it was not kept.
    pub fn push(&mut self, byte: u8) -> bool {
        if self.len == MAX_CMD_LEN {
            self.excess += 1;
            return false;
        }
        self.bytes[self.len] = byte;
        self.len += 1;
        true
    }

    /// Note a byte the line cannot hold: the line will be refused rather
    /// than run without it.
    pub fn reject(&mut self) {
        self.not_ascii = true;
    }

    /// Whether [`SerialLine::finish`] would refuse the line.
    pub fn is_refused(&self) -> bool {
        self.not_ascii || self.excess > 0
    }

    /// Remove the last byte; true if it was a kept one, so it is on screen.
    pub fn backspace(&mut self) -> bool {
        if self.excess > 0 {
            self.excess -= 1;
            return false;
        }
        let had_byte = self.len > 0;
        self.len = self.len.saturating_sub(1);
        had_byte
    }

    /// Discard the line and return how many bytes were on screen.
    pub fn clear(&mut self) -> usize {
        self.excess = 0;
        self.not_ascii = false;
        core::mem::take(&mut self.len)
    }

    /// The bytes kept so far.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    /// The finished line; the buffer is empty afterwards.
    ///
    /// # Errors
    /// [`LineError::TooLong`] or [`LineError::NotAscii`] when bytes had to
    /// be left out.
    pub fn finish(&mut self) -> Result<&[u8], LineError> {
        let (excess, not_ascii) = (self.excess, self.not_ascii);
        let len = self.clear();
        if not_ascii {
            return Err(LineError::NotAscii);
        }
        if excess > 0 {
            return Err(LineError::TooLong(len + excess));
        }
        Ok(&self.bytes[..len])
    }
}

impl Default for SerialLine {
    fn default() -> Self {
        Self::new()
    }
}

/// Completed console lines that can wait for the shell.
pub const LINE_QUEUE_DEPTH: usize = 4;

/// A bounded first-in, first-out queue of completed console lines.
pub struct LineQueue {
    lines: [[u8; MAX_CMD_LEN]; LINE_QUEUE_DEPTH],
    lens: [usize; LINE_QUEUE_DEPTH],
    head: usize,
    count: usize,
}

impl LineQueue {
    /// Drop every queued line and zero the bytes (they may hold a password),
    /// in place: a new queue by value would be 4 KiB of stack.
    pub fn wipe(&mut self) {
        for line in &mut self.lines {
            line.fill(0);
        }
        self.lens = [0; LINE_QUEUE_DEPTH];
        self.head = 0;
        self.count = 0;
    }

    /// An empty queue.
    pub const fn new() -> Self {
        Self {
            lines: [[0; MAX_CMD_LEN]; LINE_QUEUE_DEPTH],
            lens: [0; LINE_QUEUE_DEPTH],
            head: 0,
            count: 0,
        }
    }

    /// Whether no line is waiting.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Whether another line has nowhere to go; the reader then stops.
    pub fn is_full(&self) -> bool {
        self.count == LINE_QUEUE_DEPTH
    }

    /// Add a line of at most [`MAX_CMD_LEN`] bytes; false if the queue is full.
    pub fn push(&mut self, line: &[u8]) -> bool {
        if self.is_full() || line.len() > MAX_CMD_LEN {
            return false;
        }
        let slot = (self.head + self.count) % LINE_QUEUE_DEPTH;
        self.lines[slot][..line.len()].copy_from_slice(line);
        self.lens[slot] = line.len();
        self.count += 1;
        true
    }

    /// Move the oldest line into `buf`, which must hold [`MAX_CMD_LEN`] bytes.
    pub fn pop(&mut self, buf: &mut [u8]) -> Option<usize> {
        let len = self.lens[self.head];
        if self.is_empty() || buf.len() < len {
            return None;
        }
        buf[..len].copy_from_slice(&self.lines[self.head][..len]);
        self.head = (self.head + 1) % LINE_QUEUE_DEPTH;
        self.count -= 1;
        Some(len)
    }
}

impl Default for LineQueue {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::string::ToString;

    fn vars(name: &str) -> Option<String> {
        match name {
            "A" => Some("x".repeat(600)),
            "?" => Some("0".to_string()),
            _ => None,
        }
    }

    #[test]
    fn a_line_at_the_limit_is_expanded_whole() {
        let line = "a".repeat(MAX_CMD_LEN);
        assert_eq!(expand_vars(&line, vars).as_deref(), Ok(line.as_str()));
    }

    #[test]
    fn expansion_past_the_limit_is_refused_with_both_sizes() {
        let err = expand_vars("rm $A$A", vars).unwrap_err();
        assert_eq!(err.to_string(), "command too long (1203 bytes, limit 1024)");
    }

    #[test]
    fn variable_forms_and_lone_dollars() {
        let out = expand_vars("$? ${NO}|$NO| a$ $-b $\x7bc $", vars);
        assert_eq!(out.as_deref(), Ok("0 || a$ $-b $\x7bc $"));
    }

    #[test]
    fn a_long_line_keeps_its_redirect() {
        let line = format!("echo {} > /tmp/o.txt", "A".repeat(540));
        let stages = parse_pipeline(&line).unwrap();
        assert_eq!(stages[0].stdout, Redirect::Write("/tmp/o.txt"));
        assert_eq!(stages[0].args[1].len(), 540);
    }

    #[test]
    fn a_long_redirect_path_is_not_shortened() {
        let path = "p".repeat(300);
        let line = format!("echo a >> {path}");
        let stages = parse_pipeline(&line).unwrap();
        assert_eq!(stages[0].stdout, Redirect::Append(&path));
    }

    #[test]
    fn too_many_arguments_or_commands_refuse_the_line() {
        let args = "a ".repeat(MAX_ARGS + 1);
        assert_eq!(
            parse_pipeline(&args).unwrap_err(),
            LineError::TooManyArgs(33)
        );
        let pipes = "a|".repeat(MAX_PIPELINE + 1);
        assert_eq!(
            parse_pipeline(&pipes).unwrap_err(),
            LineError::TooManyStages(9)
        );
    }

    #[test]
    fn quoted_operators_are_ordinary_words() {
        let stages = parse_pipeline("echo \">\" 'a|b' it's|cat < f").unwrap();
        assert_eq!(stages.len(), 2);
        assert_eq!(
            &stages[0].args[..stages[0].argc],
            ["echo", ">", "a|b", "it's"]
        );
        assert_eq!(stages[0].stdout, Redirect::None);
        assert_eq!(stages[1].stdin, Redirect::Read("f"));
    }

    #[test]
    fn text_glued_to_a_closing_quote_is_refused_not_dropped() {
        let err = parse_pipeline("rm \"/sd/a\"bc").unwrap_err();
        assert_eq!(err, LineError::TextAfterQuote);
    }

    #[test]
    fn a_serial_line_with_non_ascii_bytes_is_refused_not_shortened() {
        let mut line = SerialLine::new();
        "rm caf".bytes().for_each(|b| {
            line.push(b);
        });
        line.reject();
        assert_eq!(line.finish(), Err(LineError::NotAscii));
        assert!(line.push(b'l'));
        assert_eq!(line.finish(), Ok(&b"l"[..]));
    }

    #[test]
    fn a_serial_line_over_the_limit_is_refused_whole() {
        let mut line = SerialLine::new();
        for _ in 0..MAX_CMD_LEN + 2 {
            line.push(b'x');
        }
        assert!(!line.backspace());
        assert_eq!(line.finish(), Err(LineError::TooLong(MAX_CMD_LEN + 1)));
        assert!(line.push(b'l') && line.push(b's'));
        assert_eq!(line.finish(), Ok(&b"ls"[..]));
    }
}
