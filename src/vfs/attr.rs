//! `stat`, `access`, `chmod`, `chown`, `utimes`, `truncate` and `statfs`.

use crate::vfs::cred::{Cred, MAY_EXEC, MAY_WRITE};
use crate::vfs::inode::{Inode, SetAttr};
use crate::vfs::mount::Location;
use crate::vfs::path::{Ctx, PathAt};
use crate::vfs::types::{
    Attr, Errno, FileKind, Result, Stat, StatFs, MODE_MASK, S_ISGID, S_ISUID, S_IXGRP,
};
use crate::vfs::Vfs;

/// A new time for `utimes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetTime {
    Keep,
    Now,
    To(u64),
}

/// The mode left after a change of owner or contents: the set-user-ID bit
/// goes, and set-group-ID too where the file is group-executable.
pub(crate) fn without_setid(mode: u32) -> u32 {
    let mut cleared = mode & !S_ISUID;
    if mode & S_IXGRP != 0 {
        cleared &= !S_ISGID;
    }
    cleared
}

/// The changes `chown` makes, after checking that `cred` may.
fn chown_changes(cred: &Cred, attr: &Attr, uid: Option<u32>, gid: Option<u32>) -> Result<SetAttr> {
    let owns = cred.uid == attr.uid;
    if !cred.chown {
        if uid.is_some_and(|uid| !owns || uid != attr.uid) {
            return Err(Errno::EPERM);
        }
        if gid.is_some_and(|gid| !owns || !cred.in_group(gid)) {
            return Err(Errno::EPERM);
        }
    }
    // Linux strips on every `chown` of a non-directory, `(-1, -1)` included.
    let strip = attr.kind != FileKind::Directory;
    Ok(SetAttr {
        uid,
        gid,
        mode: strip.then(|| without_setid(attr.mode)),
        ..SetAttr::default()
    })
}

/// The changes `utimes` makes: setting a given time needs ownership, setting
/// "now" ownership or write access.
fn time_changes(
    cred: &Cred,
    attr: &Attr,
    atime: SetTime,
    mtime: SetTime,
    now: u64,
) -> Result<SetAttr> {
    let explicit = [atime, mtime].iter().any(|t| matches!(t, SetTime::To(_)));
    if !cred.is_owner(attr.uid) {
        if explicit {
            return Err(Errno::EPERM);
        }
        cred.access(attr, MAY_WRITE)?;
    }
    let value = |time| match time {
        SetTime::Keep => None,
        SetTime::Now => Some(now),
        SetTime::To(ns) => Some(ns),
    };
    Ok(SetAttr {
        atime: value(atime),
        mtime: value(mtime),
        ..SetAttr::default()
    })
}

impl Vfs {
    pub fn stat(&self, ctx: &Ctx, at: PathAt<'_>, follow: bool) -> Result<Stat> {
        let found = self.resolve(ctx, at, follow)?;
        Ok(found.inode()?.stat())
    }

    /// Check the access `mask` (`MAY_*`) as `faccessat` does.
    pub fn access(&self, ctx: &Ctx, at: PathAt<'_>, mask: u32) -> Result<()> {
        let found = self.resolve(ctx, at, true)?;
        let inode = found.inode()?;
        if inode.kind() == FileKind::Regular {
            if mask & MAY_WRITE != 0 {
                found.mnt.require_writable()?;
            }
            if mask & MAY_EXEC != 0 && found.mnt.flags.no_exec {
                return Err(Errno::EACCES);
            }
        }
        ctx.cred.access(&inode.attr(), mask)
    }

    /// Change the attributes at `at` as `change` decides.
    fn change(
        &self,
        at: &Location,
        change: impl FnOnce(&Inode, &Attr) -> Result<SetAttr>,
    ) -> Result<()> {
        at.mnt.require_writable()?;
        let inode = at.inode()?;
        let _io = inode.io.lock();
        let mut changes = change(inode, &inode.attr())?;
        changes.ctime = Some(self.cache.now());
        inode.ops.setattr(inode, &changes)
    }

    pub fn chmod(&self, ctx: &Ctx, at: PathAt<'_>, mode: u32) -> Result<()> {
        let found = self.resolve(ctx, at, true)?;
        self.chmod_at(ctx, &found, mode)
    }

    pub fn chmod_at(&self, ctx: &Ctx, at: &Location, mode: u32) -> Result<()> {
        self.change(at, |_, attr| {
            if !ctx.cred.is_owner(attr.uid) {
                return Err(Errno::EPERM);
            }
            let mut mode = mode & MODE_MASK;
            if !ctx.cred.in_group(attr.gid) && !ctx.cred.fsetid {
                mode &= !S_ISGID;
            }
            Ok(SetAttr {
                mode: Some(mode),
                ..SetAttr::default()
            })
        })
    }

    pub fn chown(
        &self,
        ctx: &Ctx,
        at: PathAt<'_>,
        (uid, gid): (Option<u32>, Option<u32>),
        follow: bool,
    ) -> Result<()> {
        let found = self.resolve(ctx, at, follow)?;
        self.change(&found, |_, attr| chown_changes(&ctx.cred, attr, uid, gid))
    }

    pub fn utimes(
        &self,
        ctx: &Ctx,
        at: PathAt<'_>,
        (atime, mtime): (SetTime, SetTime),
        follow: bool,
    ) -> Result<()> {
        let found = self.resolve(ctx, at, follow)?;
        let now = self.cache.now();
        self.change(&found, |_, attr| {
            time_changes(&ctx.cred, attr, atime, mtime, now)
        })
    }

    pub fn truncate(&self, ctx: &Ctx, at: PathAt<'_>, size: u64) -> Result<()> {
        let found = self.resolve(ctx, at, true)?;
        let inode = found.inode()?;
        match inode.kind() {
            FileKind::Directory => return Err(Errno::EISDIR),
            FileKind::Regular => {}
            _ => return Err(Errno::EINVAL),
        }
        ctx.cred.access(&inode.attr(), MAY_WRITE)?;
        found.mnt.require_writable()?;
        inode.truncate(size)?;
        if !ctx.cred.fsetid {
            inode.update_attr(|attr| attr.mode = without_setid(attr.mode));
        }
        Ok(())
    }

    pub fn statfs(&self, ctx: &Ctx, at: PathAt<'_>) -> Result<StatFs> {
        self.resolve(ctx, at, true)?.mnt.fs.statfs()
    }
}
