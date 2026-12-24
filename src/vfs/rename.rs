//! `renameat2`: the checks Linux makes, in its order, and the two-directory
//! locking.

use crate::vfs::cred::MAY_WRITE;
use crate::vfs::dentry::Dentry;
use crate::vfs::inode::{Inode, RenameMode};
use crate::vfs::mount::Location;
use crate::vfs::path::{Ctx, Last, Parent, PathAt};
use crate::vfs::types::{Errno, Result};
use crate::vfs::wait::SleepGuard;
use crate::vfs::Vfs;
use alloc::sync::Arc;

/// One side of a rename: the directory, the name and what it names now.
struct Side<'a> {
    dir: &'a Location,
    name: &'a [u8],
    slash: bool,
    child: Arc<Dentry>,
}

impl Side<'_> {
    fn inode(&self) -> Option<&Arc<Inode>> {
        self.child.inode()
    }
}

/// Lock two directories of one volume: an ancestor before its descendant,
/// otherwise by inode number.
fn lock_dirs<'a>(
    a: (&'a Location, &'a Inode),
    b: (&'a Location, &'a Inode),
) -> (SleepGuard<'a, ()>, Option<SleepGuard<'a, ()>>) {
    if a.1.ino() == b.1.ino() {
        return (a.1.io.lock(), None);
    }
    let b_first = a.0.dentry.is_within(&b.0.dentry)
        || (!b.0.dentry.is_within(&a.0.dentry) && b.1.ino() < a.1.ino());
    let (first, second) = if b_first { (b.1, a.1) } else { (a.1, b.1) };
    let held = first.io.lock();
    (held, Some(second.io.lock()))
}

/// The error for a path whose last component is `.`, `..` or `/`.
fn names<'a>(parent: &'a Parent, error: Errno) -> Result<&'a [u8]> {
    match &parent.last {
        Last::Name(name) => Ok(name),
        _ => Err(error),
    }
}

/// Existence, trailing slashes and ancestry. Returns false when there is
/// nothing to do because both names are the same file.
fn check_names(old: &Side<'_>, new: &Side<'_>, mode: RenameMode) -> Result<bool> {
    let source = old.inode().ok_or(Errno::ENOENT)?;
    let target = new.inode();
    match (mode, target) {
        (RenameMode::NoReplace, Some(_)) => return Err(Errno::EEXIST),
        (RenameMode::Exchange, None) => return Err(Errno::ENOENT),
        (RenameMode::Exchange, Some(target)) if !target.is_dir() && new.slash => {
            return Err(Errno::ENOTDIR)
        }
        _ => {}
    }
    let new_slash = new.slash && mode != RenameMode::Exchange;
    if !source.is_dir() && (old.slash || new_slash) {
        return Err(Errno::ENOTDIR);
    }
    // The source must not be an ancestor of the target directory.
    if new.dir.dentry.is_within(&old.child) {
        return Err(Errno::EINVAL);
    }
    if old.dir.dentry.is_within(&new.child) {
        return Err(if mode == RenameMode::Exchange {
            Errno::EINVAL
        } else {
            Errno::ENOTEMPTY
        });
    }
    Ok(!target.is_some_and(|t| Arc::ptr_eq(t, source)))
}

impl Vfs {
    /// Rename `old` to `new` as `renameat2` does.
    pub fn rename(
        &self,
        ctx: &Ctx,
        old: PathAt<'_>,
        new: PathAt<'_>,
        mode: RenameMode,
    ) -> Result<()> {
        let from = self.walk_parent(ctx, old, &mut 0)?;
        let to = self.walk_parent(ctx, new, &mut 0)?;
        if !Arc::ptr_eq(&from.dir.mnt, &to.dir.mnt) {
            return Err(Errno::EXDEV);
        }
        let old_name = names(&from, Errno::EBUSY)?;
        let new_name = names(
            &to,
            if mode == RenameMode::NoReplace {
                Errno::EEXIST
            } else {
                Errno::EBUSY
            },
        )?;
        from.dir.mnt.require_writable()?;
        let (from_dir, to_dir) = (from.dir.inode()?, to.dir.inode()?);
        // Renames between directories take turns, so that ancestry holds still.
        let _tree = (!Arc::ptr_eq(from_dir, to_dir)).then(|| self.rename_lock.lock());
        let _dirs = lock_dirs((&from.dir, from_dir), (&to.dir, to_dir));
        let old = Side {
            child: self.lookup_locked(&from.dir, old_name)?,
            dir: &from.dir,
            name: old_name,
            slash: from.slash,
        };
        let new = Side {
            child: self.lookup_locked(&to.dir, new_name)?,
            dir: &to.dir,
            name: new_name,
            slash: to.slash,
        };
        self.rename_locked(ctx, &old, &new, mode)
    }

    fn rename_locked(
        &self,
        ctx: &Ctx,
        old: &Side<'_>,
        new: &Side<'_>,
        mode: RenameMode,
    ) -> Result<()> {
        if !check_names(old, new, mode)? {
            return Ok(());
        }
        self.check_rename_access(ctx, old, new, mode)?;
        let (from, to) = (old.dir.inode()?, new.dir.inode()?);
        {
            // A directory that is replaced must stay empty meanwhile.
            let replaced = new
                .inode()
                .filter(|i| i.is_dir() && mode != RenameMode::Exchange);
            let _replaced_io = replaced.map(|i| i.io.lock());
            from.ops.rename(from, old.name, to, new.name, mode)?;
        }
        self.move_names(old, new, mode);
        Ok(())
    }

    fn check_rename_access(
        &self,
        ctx: &Ctx,
        old: &Side<'_>,
        new: &Side<'_>,
        mode: RenameMode,
    ) -> Result<()> {
        let source = old.inode().ok_or(Errno::ENOENT)?;
        let exchange = mode == RenameMode::Exchange;
        self.may_remove(ctx, old.dir, source)?;
        match new.inode() {
            Some(target) => {
                self.may_remove(ctx, new.dir, target)?;
                if !exchange && source.is_dir() != target.is_dir() {
                    return Err(if source.is_dir() {
                        Errno::ENOTDIR
                    } else {
                        Errno::EISDIR
                    });
                }
            }
            None => self.require_dir_write(ctx, new.dir)?,
        }
        if new.dir.inode()?.attr().nlink == 0 {
            return Err(Errno::ENOENT);
        }
        // Moving a directory rewrites its `..`, which needs write access.
        if !old.dir.same_place(new.dir) {
            let moved = [Some(source), new.inode().filter(|_| exchange)];
            for inode in moved.into_iter().flatten().filter(|i| i.is_dir()) {
                ctx.cred.access(&inode.attr(), MAY_WRITE)?;
            }
        }
        self.require_no_mount_on(old)?;
        self.require_no_mount_on(new)
    }

    fn require_no_mount_on(&self, side: &Side<'_>) -> Result<()> {
        let at = Location {
            mnt: side.dir.mnt.clone(),
            dentry: side.child.clone(),
        };
        if self.mounts.is_mount_point(&at) {
            Err(Errno::EBUSY)
        } else {
            Ok(())
        }
    }

    fn move_names(&self, old: &Side<'_>, new: &Side<'_>, mode: RenameMode) {
        if mode == RenameMode::Exchange {
            self.dcache.move_to(&old.child, &new.dir.dentry, new.name);
            self.dcache.move_to(&new.child, &old.dir.dentry, old.name);
        } else {
            self.dcache.unlink(&new.dir.dentry, new.name);
            self.dcache.move_to(&old.child, &new.dir.dentry, new.name);
        }
        if !old.dir.mnt.fs.cacheable() {
            self.dcache.forget(&new.dir.dentry, new.name);
        }
    }
}
