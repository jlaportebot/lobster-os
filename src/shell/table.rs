//! The builtins: each command group lists its own, and one lookup finds them.

use super::cmds;
use super::redirect::ShellOut;

/// What a builtin is run with.
pub(super) struct Ctx<'a> {
    /// The command name and its arguments.
    pub args: &'a [&'a str],
    /// Where its output and messages go.
    pub out: &'a ShellOut,
    /// Its input, when it comes from a pipe or `<`.
    pub stdin: Option<&'a [u8]>,
}

/// What of a command's input and output the line may redirect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Io {
    /// Prints straight to the console: nothing can be redirected.
    Console,
    /// Prints through [`ShellOut`].
    Writes,
    /// Also reads a pipe or `<`.
    Filters,
}

/// One entry of the dispatch table.
pub(super) struct Builtin {
    /// Every name it answers to.
    pub names: &'static [&'static str],
    /// The command; returns its exit status.
    pub run: fn(&Ctx) -> i32,
    /// What may be redirected.
    pub io: Io,
}

const GROUPS: &[&[Builtin]] = &[
    cmds::apps::BUILTINS,
    cmds::desktop::BUILTINS,
    cmds::dev::BUILTINS,
    cmds::fileops::BUILTINS,
    cmds::files::BUILTINS,
    cmds::filters::BUILTINS,
    cmds::hw::BUILTINS,
    cmds::listing::BUILTINS,
    cmds::net::BUILTINS,
    cmds::pkg::BUILTINS,
    cmds::proc::BUILTINS,
    cmds::system::BUILTINS,
    cmds::text::BUILTINS,
    cmds::users::BUILTINS,
];

/// The builtin called `name`.
pub(super) fn find(name: &str) -> Option<&'static Builtin> {
    GROUPS
        .iter()
        .flat_map(|group| group.iter())
        .find(|builtin| builtin.names.contains(&name))
}
