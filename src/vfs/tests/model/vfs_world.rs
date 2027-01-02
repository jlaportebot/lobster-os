//! The operations on the file layer itself.

use super::ops::{Op, Outcome, World, PADDING, SLOTS};
use crate::vfs::attr::SetTime;
use crate::vfs::file::{File, Whence};
use crate::vfs::inode::RenameMode;
use crate::vfs::open::flags::*;
use crate::vfs::path::{Ctx, PathAt};
use crate::vfs::tests::fs::Tree;
use crate::vfs::types::{Errno, Result, Stat};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

const NS_PER_S: u64 = 1_000_000_000;

pub struct VfsWorld {
    tree: Tree,
    ctx: Ctx,
    base: String,
    open: [Option<Arc<File>>; SLOTS],
}

fn stat_of(stat: Stat) -> Outcome {
    let dir = stat.mode & 0o170000 == 0o040000;
    let size = if dir { 0 } else { stat.size };
    Outcome::Stat(stat.mode, u64::from(stat.nlink), size)
}

fn outcome(result: Result<Outcome>) -> Outcome {
    result.unwrap_or_else(|e| Outcome::Err(e.code()))
}

impl VfsWorld {
    pub fn as_root() -> Self {
        Self::build((0, 0, 0o022))
    }

    /// As the user and `umask` the other world runs with.
    pub fn as_user(identity: (u32, u32, u32)) -> Self {
        Self::build(identity)
    }

    fn build((uid, gid, umask): (u32, u32, u32)) -> Self {
        let tree = Tree::new();
        let mut base = String::new();
        for name in PADDING {
            base = format!("{base}/{name}");
            tree.mkdir(&base);
            let owner = (Some(uid), Some(gid));
            tree.vfs
                .chown(&tree.root, tree.root.path(&base), owner, true)
                .expect("chown");
        }
        let cred = if uid == 0 {
            crate::vfs::cred::Cred::root()
        } else {
            crate::vfs::cred::Cred::user(uid, gid)
        };
        let mut ctx = tree.vfs.context(cred);
        ctx.umask = umask;
        VfsWorld {
            tree,
            ctx,
            base,
            open: Default::default(),
        }
    }

    fn full(&self, path: &str) -> String {
        format!("{}/{path}", self.base)
    }

    fn name_op(&mut self, op: &Op) -> Result<Outcome> {
        let (vfs, ctx) = (&self.tree.vfs, &self.ctx);
        let full = |path: &str| self.full(path);
        match op {
            Op::Mkdir(p) => vfs.mkdir(ctx, ctx.path(&full(p)), 0o777)?,
            Op::Rmdir(p) => vfs.rmdir(ctx, ctx.path(&full(p)))?,
            Op::Unlink(p) => vfs.unlink(ctx, ctx.path(&full(p)))?,
            Op::Rename(a, b) => {
                let (a, b) = (full(a), full(b));
                vfs.rename(ctx, ctx.path(&a), ctx.path(&b), RenameMode::Replace)?
            }
            Op::Link(a, b) => {
                let (a, b) = (full(a), full(b));
                vfs.link(ctx, ctx.path(&a), ctx.path(&b), false)?
            }
            Op::Symlink(target, p) => vfs.symlink(ctx, target.as_bytes(), ctx.path(&full(p)))?,
            Op::Readlink(p) => return vfs.readlink(ctx, ctx.path(&full(p))).map(Outcome::Data),
            Op::Stat(p, follow) => return vfs.stat(ctx, ctx.path(&full(p)), *follow).map(stat_of),
            Op::Readdir(p) => return self.list(&full(p)),
            Op::Chmod(p, mode) => vfs.chmod(ctx, ctx.path(&full(p)), *mode)?,
            Op::Chown(p, uid, gid) => {
                let owner = (uid.id(ctx.cred.uid), gid.id(ctx.cred.gid));
                vfs.chown(ctx, ctx.path(&full(p)), owner, true)?
            }
            Op::Utimes(p, at) => {
                let time = at.map_or(SetTime::Now, |s| SetTime::To(s * NS_PER_S));
                vfs.utimes(ctx, ctx.path(&full(p)), (time, time), true)?
            }
            Op::Truncate(p, size) => vfs.truncate(ctx, ctx.path(&full(p)), *size)?,
            _ => return self.file_op(op),
        }
        Ok(Outcome::Done)
    }

    fn open_at(&self, path: PathAt<'_>, flags: u32) -> Result<Arc<File>> {
        self.tree.vfs.open(&self.ctx, path, flags, 0o666)
    }

    fn list(&self, path: &str) -> Result<Outcome> {
        let dir = self.open_at(self.ctx.path(path), O_RDONLY | O_DIRECTORY)?;
        let mut names = Vec::new();
        dir.readdir(|entry| {
            names.push(entry.name.to_vec());
            true
        })?;
        names.retain(|name| name != b"." && name != b"..");
        names.sort();
        Ok(Outcome::Names(names))
    }

    fn file_op(&mut self, op: &Op) -> Result<Outcome> {
        if let Op::Open(slot, path, flags) = op {
            let path = self.full(path);
            let file = self.open_at(self.ctx.path(&path), *flags)?;
            self.open[*slot] = Some(file);
            return Ok(Outcome::Done);
        }
        if let Op::Close(slot) = op {
            let closed = self.open[*slot].take().ok_or(Errno::EBADF)?;
            drop(closed);
            return Ok(Outcome::Done);
        }
        self.io_op(op)
    }

    fn io_op(&mut self, op: &Op) -> Result<Outcome> {
        let file = |slot: &usize| self.open[*slot].as_ref().ok_or(Errno::EBADF);
        let data = |mut buf: Vec<u8>, n: usize| {
            buf.truncate(n);
            Outcome::Data(buf)
        };
        Ok(match op {
            Op::Read(s, len) => {
                let mut buf = vec![0; *len];
                let n = file(s)?.read(&mut buf)?;
                data(buf, n)
            }
            Op::Write(s, byte, len) => Outcome::Num(file(s)?.write(&vec![*byte; *len])? as u64),
            Op::Pread(s, at, len) => {
                let mut buf = vec![0; *len];
                let n = file(s)?.pread(*at, &mut buf)?;
                data(buf, n)
            }
            Op::Pwrite(s, at, byte, len) => {
                Outcome::Num(file(s)?.pwrite(*at, &vec![*byte; *len])? as u64)
            }
            Op::Seek(s, offset, whence) => {
                let file = file(s)?;
                // Seeking in a directory means something else everywhere.
                if file.stat()?.mode & 0o170000 == 0o040000 {
                    return Ok(Outcome::Done);
                }
                let whence = [Whence::Set, Whence::Current, Whence::End][*whence as usize];
                Outcome::Num(file.seek(*offset, whence)?)
            }
            Op::Ftruncate(s, size) => {
                file(s)?.truncate(*size)?;
                Outcome::Done
            }
            Op::Fstat(s) => stat_of(file(s)?.stat()?),
            _ => unreachable!("handled by the callers"),
        })
    }
}

impl World for VfsWorld {
    fn apply(&mut self, op: &Op) -> Outcome {
        let result = self.name_op(op);
        outcome(result)
    }
}
