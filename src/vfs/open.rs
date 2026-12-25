//! `openat`: flags, creation, and the checks on the file that is found.

use crate::vfs::cred::{MAY_READ, MAY_WRITE};
use crate::vfs::file::File;
use crate::vfs::mount::Location;
use crate::vfs::path::{Ctx, Last, PathAt};
use crate::vfs::types::{Errno, FileKind, Result, MODE_MASK};
use crate::vfs::Vfs;
use alloc::sync::Arc;

/// Open flags, with the values of Linux on AArch64.
pub mod flags {
    pub const O_RDONLY: u32 = 0;
    pub const O_WRONLY: u32 = 0o1;
    pub const O_RDWR: u32 = 0o2;
    pub const O_ACCMODE: u32 = 0o3;
    pub const O_CREAT: u32 = 0o100;
    pub const O_EXCL: u32 = 0o200;
    pub const O_NOCTTY: u32 = 0o400;
    pub const O_TRUNC: u32 = 0o1000;
    pub const O_APPEND: u32 = 0o2000;
    pub const O_NONBLOCK: u32 = 0o4000;
    pub const O_DSYNC: u32 = 0o10_000;
    pub const O_SYNC: u32 = 0o4_010_000;
    pub const O_DIRECTORY: u32 = 0o40000;
    pub const O_NOFOLLOW: u32 = 0o100_000;
    pub const O_CLOEXEC: u32 = 0o2_000_000;
}

use flags::*;

/// The access a set of open flags asks for.
pub(crate) fn access_mask(flags: u32) -> u32 {
    let mask = match flags & O_ACCMODE {
        O_RDONLY => MAY_READ,
        O_WRONLY => MAY_WRITE,
        _ => MAY_READ | MAY_WRITE,
    };
    if flags & O_TRUNC != 0 {
        mask | MAY_WRITE
    } else {
        mask
    }
}

/// What the name led to: a file that existed, or one just made.
enum Opened {
    Found(Location),
    Created(Location),
}

impl Vfs {
    /// Open `at`. `mode` is used when `O_CREAT` creates the file.
    pub fn open(&self, ctx: &Ctx, at: PathAt<'_>, flags: u32, mode: u32) -> Result<Arc<File>> {
        if flags & O_CREAT != 0 && flags & O_DIRECTORY != 0 {
            return Err(Errno::EINVAL);
        }
        let opened = if flags & O_CREAT != 0 {
            self.open_or_create(ctx, at, flags, mode)?
        } else {
            let follow = flags & O_NOFOLLOW == 0;
            Opened::Found(self.resolve(ctx, at, follow)?)
        };
        match opened {
            // The creator gets its access whatever the new mode says.
            Opened::Created(found) => File::open(ctx, found, flags),
            Opened::Found(found) => self.open_existing(ctx, found, flags),
        }
    }

    fn open_or_create(&self, ctx: &Ctx, at: PathAt<'_>, flags: u32, mode: u32) -> Result<Opened> {
        let mut links = 0;
        let mut parent = self.walk_parent(ctx, at, &mut links)?;
        loop {
            // `.`, `..` and `/` name directories that exist.
            let Last::Name(name) = &parent.last else {
                return Err(if flags & O_EXCL != 0 {
                    Errno::EEXIST
                } else {
                    Errno::EISDIR
                });
            };
            if parent.slash {
                return Err(Errno::EISDIR);
            }
            let dir = parent.dir.inode()?;
            let child = {
                let _io = dir.io.lock();
                let child = self.lookup_locked(&parent.dir, name)?;
                if child.inode().is_none() {
                    let new = self.new_file(ctx, &parent.dir, name, mode)?;
                    return Ok(Opened::Created(new));
                }
                child
            };
            if flags & O_EXCL != 0 {
                return Err(Errno::EEXIST);
            }
            let mnt = parent.dir.mnt.clone();
            let found = self.mounts.top(Location { mnt, dentry: child });
            if found.inode()?.kind() != FileKind::Symlink || flags & O_NOFOLLOW != 0 {
                if found.inode()?.is_dir() {
                    return Err(Errno::EISDIR);
                }
                return Ok(Opened::Found(found));
            }
            parent = self.follow(ctx, &parent.dir, &found, &mut links)?;
        }
    }

    fn new_file(&self, ctx: &Ctx, dir: &Location, name: &[u8], mode: u32) -> Result<Location> {
        self.create_locked(ctx, dir, name, |inode| {
            let new = crate::vfs::ns::new_node(ctx, inode, FileKind::Regular, mode & MODE_MASK);
            inode.ops.create(inode, name, new)
        })
    }

    fn open_existing(&self, ctx: &Ctx, found: Location, flags: u32) -> Result<Arc<File>> {
        let inode = found.inode()?.clone();
        let kind = inode.kind();
        if flags & O_DIRECTORY != 0 && kind != FileKind::Directory {
            return Err(Errno::ENOTDIR);
        }
        if kind == FileKind::Symlink {
            return Err(Errno::ELOOP);
        }
        let wants = access_mask(flags);
        if kind == FileKind::Directory && wants & MAY_WRITE != 0 {
            return Err(Errno::EISDIR);
        }
        ctx.cred.access(&inode.attr(), wants)?;
        if wants & MAY_WRITE != 0 && kind == FileKind::Regular {
            found.mnt.require_writable()?;
        }
        let file = File::open(ctx, found, flags)?;
        if flags & O_TRUNC != 0 && kind == FileKind::Regular {
            file.truncate_on_open()?;
        }
        Ok(file)
    }
}
