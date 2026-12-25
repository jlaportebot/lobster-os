//! What the command groups and the shell's other parts share.

pub(super) use super::cmds::*;
pub(super) use super::redirect::ShellOut;
pub(super) use super::table::{Builtin, Ctx, Io};
pub(super) use super::*;
pub(super) use crate::cmdline::MAX_CMD_LEN;
pub(super) use crate::drivers::serial_input::read_line_blocking;
pub(super) use crate::drivers::uart::Uart10;
pub(super) use alloc::string::{String, ToString};
pub(super) use alloc::vec::Vec;
