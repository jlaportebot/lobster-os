//! The tokenizer: the only code that reads quotes, escapes and operators.

use super::LineError;
use alloc::string::String;
use alloc::vec::Vec;

/// A piece of one word, as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// Unquoted text: `*`, `?` and a leading `~` mean something in it.
    Bare(String),
    /// Quoted or escaped text, taken as it is.
    Quoted(String),
    /// `$name`; inside double quotes its value is not split or globbed.
    Var {
        /// The variable's name.
        name: String,
        /// Whether it stood inside double quotes.
        quoted: bool,
    },
}

/// One word: the pieces that were written without a space between them.
pub type Word = Vec<Part>;

/// An operator the shell carries out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Op {
    Semi,
    And,
    Or,
    Pipe,
    Background,
    In,
    Out,
    Append,
    ErrOut,
    ErrAppend,
    ErrToOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Token {
    Word(Word),
    Op(Op),
}

/// Operators by spelling, longest first; `Err` names one the shell lacks.
const OPERATORS: &[(&str, Result<Op, &str>)] = &[
    ("2>&1", Ok(Op::ErrToOut)),
    ("<<<", Err("the here-string <<<")),
    ("<<", Err("the here-document <<")),
    ("<>", Err("the operator <>")),
    ("<&", Err("the operator <&")),
    (">&", Err("the operator >&")),
    (">|", Err("the operator >|")),
    ("&>", Err("the operator &>")),
    ("|&", Err("the operator |&")),
    (";;", Err("case (;;)")),
    ("&&", Ok(Op::And)),
    ("||", Ok(Op::Or)),
    (">>", Ok(Op::Append)),
    (";", Ok(Op::Semi)),
    ("|", Ok(Op::Pipe)),
    ("&", Ok(Op::Background)),
    ("<", Ok(Op::In)),
    (">", Ok(Op::Out)),
    ("(", Err("( ) (subshells and functions)")),
    (")", Err("( ) (subshells and functions)")),
];

/// Split a line into words and operators.
///
/// # Errors
/// An operator or construct the shell lacks, or an unfinished quote.
pub(super) fn tokenize(line: &str) -> Result<Vec<Token>, LineError> {
    let mut tokens = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() && !rest.starts_with('#') {
        let (token, used) = match operator(rest)? {
            Some((op, used)) => (Token::Op(op), used),
            None => word(rest)?,
        };
        tokens.push(token);
        rest = rest[used..].trim_start();
    }
    Ok(tokens)
}

/// The operator at the start of `rest`, if one is there.
fn operator(rest: &str) -> Result<Option<(Op, usize)>, LineError> {
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits > 0 && rest[digits..].starts_with(['<', '>']) {
        return numbered(rest, digits);
    }
    match OPERATORS.iter().find(|(text, _)| rest.starts_with(text)) {
        Some((text, Ok(op))) => Ok(Some((*op, text.len()))),
        Some((_, Err(what))) => Err(LineError::Unsupported(what)),
        None => Ok(None),
    }
}

/// A redirection that names its stream, such as `2>`.
fn numbered(rest: &str, digits: usize) -> Result<Option<(Op, usize)>, LineError> {
    let number = &rest[..digits];
    if rest.starts_with("2>&1") {
        return Ok(Some((Op::ErrToOut, "2>&1".len())));
    }
    let tail = &rest[digits..];
    let (op, len) = match number {
        "1" if tail.starts_with(">>") => (Op::Append, 2),
        "2" if tail.starts_with(">>") => (Op::ErrAppend, 2),
        "1" if tail.starts_with('>') => (Op::Out, 1),
        "2" if tail.starts_with('>') => (Op::ErrOut, 1),
        _ => return Err(LineError::Unsupported("redirecting that stream number")),
    };
    if tail[len..].starts_with(['&', '|']) {
        return Err(LineError::Unsupported("the operator >& (only 2>&1)"));
    }
    Ok(Some((op, digits + len)))
}

/// Whether a character ends an unquoted word.
fn ends_word(c: char) -> bool {
    c.is_ascii_whitespace() || matches!(c, ';' | '|' | '&' | '<' | '>' | '(' | ')')
}

/// The word at the start of `rest` and the bytes it takes.
fn word(rest: &str) -> Result<(Token, usize), LineError> {
    let mut parts = Parts::default();
    let mut at = 0;
    while let Some(c) = rest[at..].chars().next().filter(|c| !ends_word(*c)) {
        let after = &rest[at + c.len_utf8()..];
        at += c.len_utf8()
            + match c {
                '\'' => parts.single_quoted(after)?,
                '"' => parts.double_quoted(after)?,
                '\\' => parts.escaped(after)?,
                '$' => parts.dollar(after, false)?,
                '`' => return Err(LineError::Unsupported("command substitution ` `")),
                _ => {
                    parts.bare.push(c);
                    0
                }
            };
    }
    Ok((Token::Word(parts.finish()), at))
}

/// The word being built.
#[derive(Default)]
struct Parts {
    done: Word,
    bare: String,
}

impl Parts {
    fn push(&mut self, part: Part) {
        if !self.bare.is_empty() {
            self.done.push(Part::Bare(core::mem::take(&mut self.bare)));
        }
        self.done.push(part);
    }

    fn finish(mut self) -> Word {
        if !self.bare.is_empty() {
            self.done.push(Part::Bare(self.bare));
        }
        self.done
    }

    /// Each of these returns the bytes it took after its first character.
    fn single_quoted(&mut self, after: &str) -> Result<usize, LineError> {
        let end = after
            .find('\'')
            .ok_or(LineError::Syntax("unterminated ' quote"))?;
        self.push(Part::Quoted(after[..end].into()));
        Ok(end + 1)
    }

    fn escaped(&mut self, after: &str) -> Result<usize, LineError> {
        let c = after
            .chars()
            .next()
            .ok_or(LineError::Unsupported("continuing a line with \\"))?;
        self.push(Part::Quoted(c.into()));
        Ok(c.len_utf8())
    }

    fn double_quoted(&mut self, after: &str) -> Result<usize, LineError> {
        let mut text = String::new();
        let mut at = 0;
        // Even an empty pair of quotes makes a word.
        self.push(Part::Quoted(String::new()));
        while let Some(c) = after[at..].chars().next() {
            at += c.len_utf8();
            match c {
                '"' => {
                    self.push(Part::Quoted(text));
                    return Ok(at);
                }
                '\\' if after[at..].starts_with(['$', '"', '\\', '`']) => {
                    text.push_str(&after[at..at + 1]);
                    at += 1;
                }
                '$' => {
                    self.push(Part::Quoted(core::mem::take(&mut text)));
                    at += self.dollar(&after[at..], true)?;
                }
                '`' => return Err(LineError::Unsupported("command substitution ` `")),
                _ => text.push(c),
            }
        }
        Err(LineError::Syntax("unterminated \" quote"))
    }

    fn dollar(&mut self, after: &str, quoted: bool) -> Result<usize, LineError> {
        let (name, used) = var_reference(after)?;
        match name {
            Some(name) => self.push(Part::Var {
                name: name.into(),
                quoted,
            }),
            None if quoted => self.push(Part::Quoted("$".into())),
            None => self.bare.push('$'),
        }
        Ok(used)
    }
}

/// The variable named right after a `$` and how many bytes the name takes.
fn var_reference(after: &str) -> Result<(Option<&str>, usize), LineError> {
    if after.starts_with("((") {
        return Err(LineError::Unsupported("arithmetic $(( ))"));
    }
    if after.starts_with('(') {
        return Err(LineError::Unsupported("command substitution $( )"));
    }
    if after.starts_with(['?', '$']) {
        return Ok((Some(&after[..1]), 1));
    }
    if after.starts_with(|c: char| c.is_ascii_digit() || "@*#!-".contains(c)) {
        return Err(LineError::Unsupported("positional and special parameters"));
    }
    let name_len = |s: &str| {
        s.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(s.len())
    };
    if let Some(braced) = after.strip_prefix('{') {
        let end = name_len(braced);
        if end == 0 || !braced[end..].starts_with('}') {
            return Err(LineError::Unsupported("that ${...} form"));
        }
        return Ok((Some(&braced[..end]), end + "{}".len()));
    }
    let end = name_len(after);
    Ok(((end > 0).then(|| &after[..end]), end))
}
