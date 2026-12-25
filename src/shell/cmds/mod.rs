//! The builtin commands, one file per group.

pub(super) mod apps;
pub(super) mod desktop;
pub(super) mod dev;
pub(super) mod fileops;
pub(super) mod files;
pub(super) mod filters;
pub(super) mod hw;
pub(super) mod listing;
pub(super) mod net;
pub(super) mod pkg;
pub(super) mod proc;
pub(super) mod system;
pub(super) mod text;
pub(super) mod users;

pub(in crate::shell) use apps::*;
pub(in crate::shell) use desktop::*;
pub(in crate::shell) use dev::*;
pub(in crate::shell) use files::*;
pub(in crate::shell) use hw::*;
pub(in crate::shell) use net::*;
pub(in crate::shell) use pkg::*;
pub(in crate::shell) use proc::*;
pub(in crate::shell) use system::*;
pub(in crate::shell) use text::*;
pub(in crate::shell) use users::*;
