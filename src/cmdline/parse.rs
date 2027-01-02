//! Words and operators to a list of pipelines. Everything the shell cannot do
//! is found here, before the first command of the line runs.

use super::lex::{tokenize, Op, Part, Token, Word};
use super::{LineError, MAX_PIPELINE};
use alloc::string::String;
use alloc::vec::Vec;

/// One redirection, in the order written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Redir {
    /// `< file`
    In(Word),
    /// `> file` or `>> file`
    Out(Word, bool),
    /// `2> file` or `2>> file`
    Err(Word, bool),
    /// `2>&1`
    ErrToOut,
}

/// One command with its assignments and redirections.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Command {
    /// `NAME=value` in front of the command.
    pub assigns: Vec<(String, Word)>,
    /// The command name and its arguments.
    pub words: Vec<Word>,
    /// Redirections.
    pub redirs: Vec<Redir>,
}

impl Command {
    fn is_empty(&self) -> bool {
        self.assigns.is_empty() && self.words.is_empty() && self.redirs.is_empty()
    }
}

/// When a pipeline runs, given the status of what ran before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Join {
    /// First of the line, or after `;`.
    Always,
    /// After `&&`.
    IfOk,
    /// After `||`.
    IfFailed,
}

/// Commands connected by `|`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    /// When it runs.
    pub join: Join,
    /// Its commands, never none.
    pub commands: Vec<Command>,
    /// It ended with `&`.
    pub background: bool,
}

/// Words that start a construct this shell does not have.
const RESERVED: &[&str] = &[
    "if", "then", "elif", "else", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "function", "select", "{", "}", "!", "[[",
];

/// Parse a whole line.
///
/// # Errors
/// Any [`LineError`] but `NotAscii`; then none of the line may run.
pub fn parse(line: &str) -> Result<Vec<Pipeline>, LineError> {
    let mut list = List::new();
    let mut tokens = tokenize(line)?.into_iter();
    while let Some(token) = tokens.next() {
        match token {
            Token::Word(word) => list.word(word)?,
            Token::Op(Op::ErrToOut) => list.command.redirs.push(Redir::ErrToOut),
            Token::Op(op @ (Op::In | Op::Out | Op::Append | Op::ErrOut | Op::ErrAppend)) => {
                let Some(Token::Word(target)) = tokens.next() else {
                    return Err(LineError::Syntax("a redirection needs a file name"));
                };
                list.command.redirs.push(redirection(op, target));
            }
            Token::Op(op) => list.join(op)?,
        }
    }
    list.finish()
}

fn redirection(op: Op, target: Word) -> Redir {
    match op {
        Op::In => Redir::In(target),
        Op::ErrOut => Redir::Err(target, false),
        Op::ErrAppend => Redir::Err(target, true),
        other => Redir::Out(target, other == Op::Append),
    }
}

/// The list being built.
struct List {
    done: Vec<Pipeline>,
    commands: Vec<Command>,
    command: Command,
    join: Join,
}

impl List {
    fn new() -> Self {
        Self {
            done: Vec::new(),
            commands: Vec::new(),
            command: Command::default(),
            join: Join::Always,
        }
    }

    fn word(&mut self, word: Word) -> Result<(), LineError> {
        if self.command.words.is_empty() {
            if let Some(assignment) = assignment(&word) {
                self.command.assigns.push(assignment);
                return Ok(());
            }
            if let [Part::Bare(text)] = word.as_slice() {
                if let Some(reserved) = RESERVED.iter().find(|r| *r == text) {
                    return Err(LineError::Unsupported(reserved));
                }
            }
        }
        self.command.words.push(word);
        Ok(())
    }

    /// End the command at `|`, or the pipeline at any other operator.
    fn join(&mut self, op: Op) -> Result<(), LineError> {
        if self.command.is_empty() {
            return Err(LineError::Syntax("an operator has no command before it"));
        }
        self.commands.push(core::mem::take(&mut self.command));
        if op == Op::Pipe {
            return Ok(());
        }
        self.end_pipeline(op == Op::Background)?;
        self.join = match op {
            Op::And => Join::IfOk,
            Op::Or => Join::IfFailed,
            _ => Join::Always,
        };
        Ok(())
    }

    fn end_pipeline(&mut self, background: bool) -> Result<(), LineError> {
        if self.commands.len() > MAX_PIPELINE {
            return Err(LineError::TooManyStages(self.commands.len()));
        }
        self.done.push(Pipeline {
            join: self.join,
            commands: core::mem::take(&mut self.commands),
            background,
        });
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<Pipeline>, LineError> {
        if !self.command.is_empty() {
            self.commands.push(core::mem::take(&mut self.command));
            self.end_pipeline(false)?;
        } else if !self.commands.is_empty() || self.join != Join::Always {
            return Err(LineError::Syntax("the line ends in an operator"));
        }
        Ok(self.done)
    }
}

/// `NAME=value`, if the word starts with an unquoted name and `=`.
fn assignment(word: &Word) -> Option<(String, Word)> {
    let Some(Part::Bare(first)) = word.first() else {
        return None;
    };
    let (name, value) = first.split_once('=')?;
    let is_name = !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !is_name {
        return None;
    }
    let mut rest = Word::new();
    if !value.is_empty() {
        rest.push(Part::Bare(value.into()));
    }
    rest.extend_from_slice(&word[1..]);
    Some((name.into(), rest))
}
