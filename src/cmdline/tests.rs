//! Lines and what they mean: a table of line → commands, redirections or error.

use super::*;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

struct Fake;

impl Shell for Fake {
    fn var(&self, name: &str) -> Option<String> {
        match name {
            "A" => Some("one  two".to_string()),
            "OP" => Some("; rm x > y".to_string()),
            "?" => Some("0".to_string()),
            _ => None,
        }
    }

    fn home(&self) -> String {
        "/home/u".to_string()
    }

    fn list(&self, path: &str) -> Vec<String> {
        let names: &[&str] = match path {
            "" => &["b.txt", "a.txt", ".hidden.txt", "d"],
            "d/" => &["c.rs"],
            _ => &[],
        };
        names.iter().map(|n| n.to_string()).collect()
    }
}

fn words(list: &[Word]) -> String {
    let args: Vec<String> = list.iter().flat_map(|w| expand_word(w, &Fake)).collect();
    args.iter()
        .map(|a| format!("[{a}]"))
        .collect::<Vec<_>>()
        .concat()
}

/// A line as `join command {redirections} | command &`.
fn show(line: &str) -> String {
    let list = match parse(line) {
        Ok(list) => list,
        Err(err) => return format!("error: {err}"),
    };
    let command = |c: &Command| {
        let mut text = String::new();
        for (name, value) in &c.assigns {
            text += &format!("{name}={}", words(core::slice::from_ref(value)));
        }
        text += &words(&c.words);
        for redir in &c.redirs {
            let one = |w: &Word| words(core::slice::from_ref(w));
            text += &match redir {
                Redir::In(w) => format!("{{<{}}}", one(w)),
                Redir::Out(w, false) => format!("{{>{}}}", one(w)),
                Redir::Out(w, true) => format!("{{>>{}}}", one(w)),
                Redir::Err(w, false) => format!("{{2>{}}}", one(w)),
                Redir::Err(w, true) => format!("{{2>>{}}}", one(w)),
                Redir::ErrToOut => "{2>&1}".to_string(),
            };
        }
        text
    };
    list.iter()
        .map(|p| {
            let join = match p.join {
                Join::Always => "",
                Join::IfOk => "&& ",
                Join::IfFailed => "|| ",
            };
            let commands: Vec<String> = p.commands.iter().map(command).collect();
            let amp = if p.background { " &" } else { "" };
            format!("{join}{}{amp}", commands.join(" | "))
        })
        .collect::<Vec<_>>()
        .join(" ; ")
}

#[test]
fn lines_mean_what_a_posix_shell_means_by_them() {
    for (line, want) in [
        (
            "echo a > /tmp/q && echo b",
            "[echo][a]{>[/tmp/q]} ; && [echo][b]",
        ),
        ("a;b || c&&d;", "[a] ; [b] ; || [c] ; && [d]"),
        (
            "echo \"a  b\" 'c;d' e\\ f g\\>h",
            "[echo][a  b][c;d][e f][g>h]",
        ),
        ("echo a\"b c\"'d'e \"\" ''", "[echo][ab cde][][]"),
        ("echo \">\" 'a|b'|cat<f", "[echo][>][a|b] | [cat]{<[f]}"),
        (
            "c 2> e >>o 2>&1 2>>x 1>y",
            "[c]{2>[e]}{>>[o]}{2>&1}{2>>[x]}{>[y]}",
        ),
        ("echo a2>f", "[echo][a2]{>[f]}"),
        ("echo $A \"$A\" x$NO $NO", "[echo][one][two][one  two][x]"),
        ("echo $OP ${OP}", "[echo][;][rm][x][>][y][;][rm][x][>][y]"),
        ("echo '$A' \\$A a$ \"$ $?\"", "[echo][$A][$A][a$][$ 0]"),
        (
            "echo ~ ~/x a~ '~' ~x",
            "[echo][/home/u][/home/u/x][a~][~][~x]",
        ),
        (
            "ls *.txt d/*.rs ?.txt",
            "[ls][a.txt][b.txt][d/c.rs][a.txt][b.txt]",
        ),
        ("ls *.none '*.txt' \\*", "[ls][*.none][*.txt][*]"),
        ("ls .*.txt */c.rs", "[ls][.hidden.txt][d/c.rs]"),
        ("N=1 M=\"a b\"", "N=[1]M=[a b]"),
        ("echo N=1", "[echo][N=1]"),
        ("echo hi # > not a redirect", "[echo][hi]"),
        ("echo a#b if { }", "[echo][a#b][if][{][}]"),
        ("run x &", "[run][x] &"),
    ] {
        assert_eq!(show(line), want, "{line}");
    }
}

#[test]
fn what_the_shell_cannot_do_is_named_and_nothing_parses() {
    for (line, named) in [
        ("echo a; cat << EOF", "here-document <<"),
        ("cat <<< x", "here-string <<<"),
        ("echo a >&2", "operator >&"),
        ("echo a &> f", "operator &>"),
        ("echo a 2>&2", "operator >& (only 2>&1)"),
        ("a |& b", "operator |&"),
        ("echo a >| f", "operator >|"),
        ("echo a 3> f", "stream number"),
        ("(cd x)", "subshells"),
        ("f() { x; }", "functions"),
        ("echo $(date)", "command substitution"),
        ("echo `date`", "command substitution"),
        ("echo \"$(date)\"", "command substitution"),
        ("echo $((1+1))", "arithmetic"),
        ("echo ${A:-b}", "${...}"),
        ("echo $1", "positional"),
        ("echo a; for i in a; do x; done", "for"),
        ("if true", "if"),
        ("while x", "while"),
        ("! a", "!"),
        ("echo a \\", "continuing a line"),
    ] {
        let got = show(line);
        assert!(
            got.contains(named) && got.ends_with("this shell"),
            "{line}: {got}"
        );
    }
    for line in [
        "echo 'a", "echo \"a", "| a", "a |", "a &&", "a ; ; b", "a >", "a > ; b", "&& a",
    ] {
        assert!(
            show(line).starts_with("error: syntax error"),
            "{line}: {}",
            show(line)
        );
    }
}

#[test]
fn a_long_redirect_path_is_not_shortened() {
    let path = "p".repeat(300);
    assert_eq!(
        show(&format!("echo a >> {path}")),
        format!("[echo][a]{{>>[{path}]}}")
    );
}

#[test]
fn too_many_commands_in_a_pipe_refuse_the_line() {
    let pipes = format!("{}a", "a|".repeat(MAX_PIPELINE));
    assert_eq!(parse(&pipes), Err(LineError::TooManyStages(9)));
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
