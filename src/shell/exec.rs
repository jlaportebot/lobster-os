//! Run a parsed line: each pipeline is expanded just before it runs.

use super::redirect::{self, Messages, Output, ShellOut, Stage, Target, Wiring};
use super::table::{self, Ctx};
use crate::cmdline::{expand_value, expand_word, Command, Join, Part, Pipeline, Redir, Word};
use crate::cmdline::{LineError, Shell, MAX_ARGS};
use alloc::string::String;
use alloc::vec::Vec;

/// Exit status of a name that is no command.
const NOT_FOUND: i32 = 127;

/// The shell's variables and files, as expansion sees them.
struct Live;

impl Shell for Live {
    fn var(&self, name: &str) -> Option<String> {
        match name {
            "$" => Some(alloc::format!("{}", crate::sched::current_pid())),
            "?" => Some(alloc::format!("{}", super::last_exit_code())),
            _ => super::env_get(name).map(String::from),
        }
    }

    fn home(&self) -> String {
        crate::users::home_path()
    }

    fn list(&self, path: &str) -> Vec<String> {
        let dir = super::resolve_path(if path.is_empty() { "." } else { path });
        crate::vfs::api::list_dir(&dir)
            .map(|entries| entries.iter().map(|e| e.name_str().into()).collect())
            .unwrap_or_default()
    }
}

/// The word as typed, if nothing in it has to be expanded.
pub(super) fn literal(word: &Word) -> Option<&str> {
    match word.as_slice() {
        [Part::Bare(text)] => Some(text),
        _ => None,
    }
}

/// Why the line cannot run, found before any of it does.
pub(super) fn check(list: &[Pipeline]) -> Option<String> {
    list.iter().enumerate().find_map(|(index, pipeline)| {
        let is_last = index + 1 == list.len();
        check_pipeline(pipeline, is_last)
    })
}

fn check_pipeline(pipeline: &Pipeline, is_last: bool) -> Option<String> {
    let count = pipeline.commands.len();
    pipeline
        .commands
        .iter()
        .enumerate()
        .find_map(|(at, command)| {
            let name = command.words.first().and_then(literal);
            if !command.assigns.is_empty() && (!command.words.is_empty() || count > 1) {
                return Some("NAME=value in front of a command is not supported".into());
            }
            if pipeline.background && name != Some("run") {
                return Some("job control (&) is only supported for `run`".into());
            }
            if name == Some("run") && (!is_last || count > 1) {
                return Some("run: returns before its program ends, so it must be last".into());
            }
            let wiring = wiring(command, at, count);
            let name = name?;
            redirect::misplaced(name, table::find(name).map(|b| b.io), wiring)
        })
}

fn wiring(command: &Command, at: usize, count: usize) -> Wiring {
    let is_input = |r: &Redir| matches!(r, Redir::In(_));
    let outputs = command.redirs.iter().filter(|r| !is_input(r)).count();
    Wiring {
        is_piped_into: at > 0,
        reads_file: command.redirs.iter().any(is_input),
        is_redirected: outputs > 0,
        is_feeding: at + 1 < count,
    }
}

/// Run the list; returns why a pipeline was refused.
pub(super) fn run(list: &[Pipeline]) -> Result<(), String> {
    for pipeline in list {
        let status = super::last_exit_code();
        let is_due = match pipeline.join {
            Join::Always => true,
            Join::IfOk => status == 0,
            Join::IfFailed => status != 0,
        };
        if is_due {
            run_pipeline(pipeline)?;
        }
    }
    Ok(())
}

fn run_pipeline(pipeline: &Pipeline) -> Result<(), String> {
    super::set_background(pipeline.background);
    let count = pipeline.commands.len();
    let mut stages = Vec::new();
    for (at, command) in pipeline.commands.iter().enumerate() {
        stages.push(expanded(command, at + 1 < count)?);
    }
    if let Some(why) = redirect::refusal(&stages) {
        return Err(why);
    }
    if stages.iter().all(|stage| stage.args.is_empty()) {
        return assign(pipeline);
    }
    let mut piped: Option<Vec<u8>> = None;
    for (at, stage) in stages.into_iter().enumerate() {
        let pipes_on = at + 1 < count;
        let (code, output) = run_stage(stage, piped.as_deref());
        super::set_last_exit_code(code);
        // A failure ends the pipe: nothing is written from failed output.
        if code != 0 && pipes_on {
            break;
        }
        piped = pipes_on.then_some(output);
    }
    Ok(())
}

/// A line of assignments only, or one that expanded to nothing.
fn assign(pipeline: &Pipeline) -> Result<(), String> {
    for (name, value) in pipeline.commands.iter().flat_map(|c| &c.assigns) {
        super::env_set(name, &expand_value(value, &Live))
            .map_err(|why| alloc::format!("{name}: {why}"))?;
    }
    super::set_last_exit_code(0);
    Ok(())
}

/// Expand one command's words and redirect targets.
fn expanded(command: &Command, is_feeding: bool) -> Result<Stage, String> {
    let mut stage = Stage {
        args: command
            .words
            .iter()
            .flat_map(|word| expand_word(word, &Live))
            .collect(),
        output: if is_feeding {
            Output::Pipe
        } else {
            Output::Console
        },
        ..Stage::default()
    };
    if stage.args.len() > MAX_ARGS {
        return Err(alloc::format!(
            "{}",
            LineError::TooManyArgs(stage.args.len())
        ));
    }
    for redir in &command.redirs {
        apply(redir, &mut stage, is_feeding)?;
    }
    Ok(stage)
}

/// Apply one redirection; they take effect in the order written.
fn apply(redir: &Redir, stage: &mut Stage, is_feeding: bool) -> Result<(), String> {
    let file = |word: &Word| -> Result<String, String> {
        let mut names = expand_word(word, &Live);
        match (names.pop(), names.is_empty()) {
            (Some(name), true) => Ok(super::resolve_path(&name)),
            _ => Err("a redirection needs exactly one file name".into()),
        }
    };
    let target = |word: &Word, is_append: bool| -> Result<Target, String> {
        Ok(Target {
            path: file(word)?,
            is_append,
        })
    };
    match redir {
        Redir::In(word) => stage.input = Some(file(word)?),
        Redir::Out(word, is_append) => {
            if matches!(stage.output, Output::File(_)) || is_feeding {
                return Err("output can go to one place only".into());
            }
            stage.output = Output::File(target(word, *is_append)?);
        }
        Redir::Err(word, is_append) => stage.messages = Messages::File(target(word, *is_append)?),
        Redir::ErrToOut if stage.output == Output::Console => stage.messages = Messages::Console,
        Redir::ErrToOut => stage.messages = Messages::WithOutput,
    }
    Ok(())
}

/// Run one command, returning its exit status and the input of the next.
fn run_stage(stage: Stage, piped: Option<&[u8]>) -> (i32, Vec<u8>) {
    let args: Vec<&str> = stage.args.iter().map(String::as_str).collect();
    let out = ShellOut::new(stage.output, stage.messages);
    let Some(&name) = args.first() else {
        return out.finish(0);
    };
    let is_fed = piped.is_some() || stage.input.is_some();
    if super::refused_in_terminal(&args, is_fed) {
        return (1, Vec::new());
    }
    let read = stage.input.as_deref().map(crate::vfs::api::read_file);
    let file = match read.transpose() {
        Ok(file) => file,
        Err(err) => {
            out.err(&alloc::format!("{name}: cannot read the input: {err:?}"));
            return out.finish(1);
        }
    };
    let ctx = Ctx {
        args: &args,
        out: &out,
        stdin: piped.or(file.as_deref()),
    };
    let code = match table::find(name) {
        Some(builtin) => (builtin.run)(&ctx),
        None => {
            out.err(&alloc::format!(
                "Unknown command: {name}\r\nType 'help' for available commands."
            ));
            NOT_FOUND
        }
    };
    out.finish(code)
}
