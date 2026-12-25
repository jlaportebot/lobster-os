//! The limits of one shell command line and the code that reads it.
//!
//! Every stage from the keyboard to the builtin either carries a line whole
//! or refuses it with a [`LineError`]: a command that was cut short can
//! delete another file or lose its redirect, so nothing is ever truncated.
//!
//! [`lex`] splits a line into words and operators, [`parse`] builds the list
//! of pipelines and refuses what the shell cannot do, and [`expand`] turns
//! the words of one command into arguments just before it runs.

mod expand;
mod lex;
mod parse;
mod queue;

pub use expand::{expand_value, expand_word, Shell};
pub use lex::{Part, Word};
pub use parse::{parse, Command, Join, Pipeline, Redir};
pub use queue::{LineQueue, SerialLine, LINE_QUEUE_DEPTH};

/// Longest command line in bytes, as typed and after variable expansion.
/// The serial console, the Terminal window and the shell share it.
pub const MAX_CMD_LEN: usize = 1024;
/// Most arguments of one command after expansion, its name included.
pub const MAX_ARGS: usize = 256;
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
    /// Shell syntax this shell does not do; it is named.
    Unsupported(&'static str),
    /// The line is not well formed.
    Syntax(&'static str),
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
            Self::Unsupported(what) => write!(f, "{what} is not supported by this shell"),
            Self::Syntax(what) => write!(f, "syntax error: {what}"),
            Self::NotAscii => f.write_str("non-ASCII input is not supported; command not run"),
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests;
