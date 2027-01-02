//! One word to arguments: variables, `~`, field splitting and `*` / `?`.

use super::lex::{Part, Word};
use alloc::string::String;
use alloc::vec::Vec;

/// What expansion asks of the shell and the file system.
pub trait Shell {
    /// The value of `$name`.
    fn var(&self, name: &str) -> Option<String>;
    /// What `~` stands for.
    fn home(&self) -> String;
    /// The names in the directory `path`, as typed (empty: the current one).
    fn list(&self, path: &str) -> Vec<String>;
}

/// A character of a field and whether it can act as a wildcard.
type Field = Vec<(char, bool)>;

/// The arguments a word stands for: none, one or several.
pub fn expand_word(word: &Word, shell: &dyn Shell) -> Vec<String> {
    fields(word, shell)
        .into_iter()
        .flat_map(|field| glob(&field, shell))
        .collect()
}

/// Substitute variables and `~`, splitting unquoted values at white space.
fn fields(word: &Word, shell: &dyn Shell) -> Vec<Field> {
    let mut done = Vec::new();
    let mut field: Option<Field> = None;
    for (index, part) in word.iter().enumerate() {
        match part {
            Part::Bare(text) => {
                let at_end = index + 1 == word.len();
                let home = (index == 0).then(|| tilde(text, at_end)).flatten();
                let current = field.get_or_insert_with(Vec::new);
                if let Some(rest) = home {
                    current.extend(shell.home().chars().map(|c| (c, false)));
                    current.extend(rest.chars().map(|c| (c, true)));
                } else {
                    current.extend(text.chars().map(|c| (c, true)));
                }
            }
            Part::Quoted(text) => {
                let current = field.get_or_insert_with(Vec::new);
                current.extend(text.chars().map(|c| (c, false)));
            }
            Part::Var { name, quoted: true } => {
                let value = shell.var(name).unwrap_or_default();
                let current = field.get_or_insert_with(Vec::new);
                current.extend(value.chars().map(|c| (c, false)));
            }
            Part::Var { name, .. } => {
                split(&shell.var(name).unwrap_or_default(), &mut field, &mut done);
            }
        }
    }
    done.extend(field);
    done
}

/// What follows a leading `~` that stands for the home directory.
fn tilde(text: &str, at_end: bool) -> Option<&str> {
    let rest = text.strip_prefix('~')?;
    (rest.starts_with('/') || (rest.is_empty() && at_end)).then_some(rest)
}

fn split(value: &str, field: &mut Option<Field>, done: &mut Vec<Field>) {
    for c in value.chars() {
        if c.is_ascii_whitespace() {
            done.extend(field.take());
        } else {
            field.get_or_insert_with(Vec::new).push((c, true));
        }
    }
}

fn is_wild(&(c, live): &(char, bool)) -> bool {
    live && matches!(c, '*' | '?')
}

fn text(field: &[(char, bool)]) -> String {
    field.iter().map(|&(c, _)| c).collect()
}

/// The paths a field matches, sorted; itself if it has no wildcard or
/// matches nothing.
fn glob(field: &[(char, bool)], shell: &dyn Shell) -> Vec<String> {
    if !field.iter().any(is_wild) {
        return alloc::vec![text(field)];
    }
    let mut paths = alloc::vec![String::new()];
    for (index, segment) in field.split(|&(c, _)| c == '/').enumerate() {
        let slash = if index == 0 { "" } else { "/" };
        paths = paths
            .iter()
            .flat_map(|base| step(base, slash, segment, shell))
            .collect();
    }
    paths.retain(|path| exists(path, shell));
    if paths.is_empty() {
        return alloc::vec![text(field)];
    }
    paths.sort_unstable();
    paths
}

/// Extend `base` by the names one segment of the pattern stands for.
fn step(base: &str, slash: &str, segment: &[(char, bool)], shell: &dyn Shell) -> Vec<String> {
    let prefix = alloc::format!("{base}{slash}");
    if !segment.iter().any(is_wild) {
        return alloc::vec![prefix + &text(segment)];
    }
    let shows_hidden = segment.first().is_some_and(|&(c, _)| c == '.');
    shell
        .list(&prefix)
        .into_iter()
        .filter(|name| shows_hidden || !name.starts_with('.'))
        .filter(|name| matches(segment, &name.chars().collect::<Vec<_>>()))
        .map(|name| alloc::format!("{prefix}{name}"))
        .collect()
}

/// Whether `path` names something, seen through its directory's listing.
fn exists(path: &str, shell: &dyn Shell) -> bool {
    let trimmed = path.trim_end_matches('/');
    let cut = trimmed.rfind('/').map_or(0, |at| at + 1);
    let (dir, name) = trimmed.split_at(cut);
    matches!(name, "" | "." | "..") || shell.list(dir).iter().any(|n| n == name)
}

/// `*` and `?` matching of one name.
fn matches(pattern: &[(char, bool)], name: &[char]) -> bool {
    let Some((first, rest)) = pattern.split_first() else {
        return name.is_empty();
    };
    if is_wild(first) && first.0 == '*' {
        return (0..=name.len()).any(|skip| matches(rest, &name[skip..]));
    }
    name.split_first().is_some_and(|(&c, tail)| {
        (c == first.0 || (is_wild(first) && first.0 == '?')) && matches(rest, tail)
    })
}

/// The single string an assignment stores: expanded, never split or globbed.
pub fn expand_value(word: &Word, shell: &dyn Shell) -> String {
    let quoted: Word = word
        .iter()
        .map(|part| match part {
            Part::Var { name, .. } => Part::Var {
                name: name.clone(),
                quoted: true,
            },
            other => other.clone(),
        })
        .collect();
    text(&fields(&quoted, shell).concat())
}
