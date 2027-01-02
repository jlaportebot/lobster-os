//! Operations that add or remove names: `mkdir`, `mknod`, `symlink`, `link`,
//! `unlink`, `rmdir`, and `readlink`.

use crate::vfs::cred::{MAY_EXEC, MAY_WRITE};
use crate::vfs::dentry::Dentry;
use crate::vfs::inode::{Inode, NewNode};
use crate::vfs::mount::Location;
use crate::vfs::path::{Ctx, Last, PathAt};
use crate::vfs::types::{Errno, FileKind, Result, PATH_MAX, S_ISGID, S_ISVTX};
use crate::vfs::Vfs;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Mode bits `mkdir` takes from its argument.
const MKDIR_MODE_MASK: u32 = 0o777 | S_ISVTX;

/// Owner and mode of something `ctx` creates in `dir`. A set-group-ID
/// directory hands its group down, and to subdirectories the bit too.
pub(crate) fn new_node(ctx: &Ctx, dir: &Inode, kind: FileKind, mode: u32) -> NewNode {
    let parent = dir.attr();
    let inherit = parent.mode & S_ISGID != 0;
    let mut mode = mode & !ctx.umask;
    if inherit && kind == FileKind::Directory {
        mode |= S_ISGID;
    }
    NewNode {
        mode,
        uid: ctx.cred.uid,
        gid: if inherit { parent.gid } else { ctx.cred.gid },
    }
}

impl Vfs {
    /// Check that `ctx` may add or remove names in `dir`.
    pub(crate) fn require_dir_write(&self, ctx: &Ctx, dir: &Location) -> Result<()> {
        dir.mnt.require_writable()?;
        ctx.cred.access(&dir.inode()?.attr(), MAY_WRITE | MAY_EXEC)
    }

    /// Create `name` in `dir`, whose I/O lock the caller holds, after the
    /// caller saw that the name is free.
    pub(crate) fn create_locked(
        &self,
        ctx: &Ctx,
        dir: &Location,
        name: &[u8],
        make: impl FnOnce(&Inode) -> Result<Arc<Inode>>,
    ) -> Result<Location> {
        self.require_dir_write(ctx, dir)?;
        let inode = dir.inode()?;
        if inode.attr().nlink == 0 {
            return Err(Errno::ENOENT);
        }
        let child = make(inode)?;
        let dentry = self.dcache.add(&dir.dentry, name, Some(child));
        let mnt = dir.mnt.clone();
        Ok(Location { mnt, dentry })
    }

    /// Walk to the parent of `at` and run `make` there if the name is free.
    fn create_at(
        &self,
        ctx: &Ctx,
        at: PathAt<'_>,
        kind: FileKind,
        make: impl FnOnce(&Inode, &[u8]) -> Result<Arc<Inode>>,
    ) -> Result<Location> {
        let parent = self.walk_parent(ctx, at, &mut 0)?;
        let Last::Name(name) = &parent.last else {
            return Err(Errno::EEXIST);
        };
        let dir = parent.dir.inode()?;
        let _io = dir.io.lock();
        if self.lookup_locked(&parent.dir, name)?.inode().is_some() {
            return Err(Errno::EEXIST);
        }
        // Only a directory may be named with a trailing slash.
        if parent.slash && kind != FileKind::Directory {
            return Err(Errno::ENOENT);
        }
        self.create_locked(ctx, &parent.dir, name, |dir| make(dir, name))
    }

    pub fn mkdir(&self, ctx: &Ctx, at: PathAt<'_>, mode: u32) -> Result<()> {
        let kind = FileKind::Directory;
        self.create_at(ctx, at, kind, |dir, name| {
            let new = new_node(ctx, dir, kind, mode & MKDIR_MODE_MASK);
            dir.ops.mkdir(dir, name, new)
        })
        .map(drop)
    }

    /// Create a device node, FIFO, socket or empty regular file. Who may make
    /// device nodes is for the system call to check.
    pub fn mknod(
        &self,
        ctx: &Ctx,
        at: PathAt<'_>,
        kind: FileKind,
        mode: u32,
        rdev: u64,
    ) -> Result<()> {
        if matches!(kind, FileKind::Directory | FileKind::Symlink) {
            return Err(Errno::EPERM);
        }
        self.create_at(ctx, at, kind, |dir, name| {
            let new = new_node(ctx, dir, kind, mode);
            if kind == FileKind::Regular {
                dir.ops.create(dir, name, new)
            } else {
                dir.ops.mknod(dir, name, new, kind, rdev)
            }
        })
        .map(drop)
    }

    pub fn symlink(&self, ctx: &Ctx, target: &[u8], at: PathAt<'_>) -> Result<()> {
        if target.is_empty() {
            return Err(Errno::ENOENT);
        }
        if target.len() >= PATH_MAX {
            return Err(Errno::ENAMETOOLONG);
        }
        self.create_at(ctx, at, FileKind::Symlink, |dir, name| {
            let mut new = new_node(ctx, dir, FileKind::Symlink, 0);
            new.mode = 0o777;
            dir.ops.symlink(dir, name, new, target)
        })
        .map(drop)
    }

    pub fn readlink(&self, ctx: &Ctx, at: PathAt<'_>) -> Result<Vec<u8>> {
        let found = self.resolve(ctx, at, false)?;
        let inode = found.inode()?;
        inode.ops.readlink(inode)
    }

    /// Give the file at `old` the further name `new`; `follow` follows a
    /// symbolic link at `old`.
    pub fn link(&self, ctx: &Ctx, old: PathAt<'_>, new: PathAt<'_>, follow: bool) -> Result<()> {
        let source = self.resolve(ctx, old, follow)?;
        let target = source.inode()?.clone();
        let parent = self.walk_parent(ctx, new, &mut 0)?;
        let Last::Name(name) = &parent.last else {
            return Err(Errno::EEXIST);
        };
        let dir = parent.dir.inode()?;
        let _io = dir.io.lock();
        if self.lookup_locked(&parent.dir, name)?.inode().is_some() {
            return Err(Errno::EEXIST);
        }
        if parent.slash {
            return Err(Errno::ENOENT);
        }
        if !Arc::ptr_eq(&source.mnt, &parent.dir.mnt) {
            return Err(Errno::EXDEV);
        }
        self.require_dir_write(ctx, &parent.dir)?;
        if target.is_dir() {
            return Err(Errno::EPERM);
        }
        // Held so that an unlink in another directory cannot drop the last
        // name between the check and the new one.
        let _source = target.io.lock();
        if target.attr().nlink == 0 || dir.attr().nlink == 0 {
            return Err(Errno::ENOENT);
        }
        dir.ops.link(dir, name, &target)?;
        self.dcache
            .add(&parent.dir.dentry, name, Some(target.clone()));
        Ok(())
    }

    /// The checks on a name about to be removed from `dir`.
    pub(crate) fn may_remove(&self, ctx: &Ctx, dir: &Location, victim: &Inode) -> Result<()> {
        ctx.cred
            .access(&dir.inode()?.attr(), MAY_WRITE | MAY_EXEC)?;
        ctx.cred.may_delete(&dir.inode()?.attr(), &victim.attr())
    }

    fn require_not_mount_point(&self, dir: &Location, child: &Arc<Dentry>) -> Result<()> {
        let at = Location {
            mnt: dir.mnt.clone(),
            dentry: child.clone(),
        };
        if self.mounts.is_mount_point(&at) {
            Err(Errno::EBUSY)
        } else {
            Ok(())
        }
    }

    pub fn unlink(&self, ctx: &Ctx, at: PathAt<'_>) -> Result<()> {
        let parent = self.walk_parent(ctx, at, &mut 0)?;
        let Last::Name(name) = &parent.last else {
            return Err(Errno::EISDIR);
        };
        parent.dir.mnt.require_writable()?;
        let dir = parent.dir.inode()?;
        let _io = dir.io.lock();
        let child = self.lookup_locked(&parent.dir, name)?;
        let victim = child.inode().ok_or(Errno::ENOENT)?;
        if parent.slash {
            return Err(if victim.is_dir() {
                Errno::EISDIR
            } else {
                Errno::ENOTDIR
            });
        }
        self.may_remove(ctx, &parent.dir, victim)?;
        if victim.is_dir() {
            return Err(Errno::EISDIR);
        }
        self.require_not_mount_point(&parent.dir, &child)?;
        {
            // The link count changes under the file's lock, as in `link`.
            let _victim_io = victim.io.lock();
            dir.ops.unlink(dir, name)?;
        }
        self.dcache.unlink(&parent.dir.dentry, name);
        Ok(())
    }

    pub fn rmdir(&self, ctx: &Ctx, at: PathAt<'_>) -> Result<()> {
        let parent = self.walk_parent(ctx, at, &mut 0)?;
        let name = match &parent.last {
            Last::Name(name) => name,
            Last::Dot => return Err(Errno::EINVAL),
            Last::DotDot => return Err(Errno::ENOTEMPTY),
            Last::Root => return Err(Errno::EBUSY),
        };
        parent.dir.mnt.require_writable()?;
        let dir = parent.dir.inode()?;
        let _io = dir.io.lock();
        let child = self.lookup_locked(&parent.dir, name)?;
        let victim = child.inode().ok_or(Errno::ENOENT)?;
        self.may_remove(ctx, &parent.dir, victim)?;
        if !victim.is_dir() {
            return Err(Errno::ENOTDIR);
        }
        self.require_not_mount_point(&parent.dir, &child)?;
        {
            // Nothing may be created in it while it is checked and removed.
            let _child_io = victim.io.lock();
            dir.ops.rmdir(dir, name)?;
        }
        self.dcache.unlink(&parent.dir.dentry, name);
        Ok(())
    }
}
