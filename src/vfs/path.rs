//! Path walking: components, `.` and `..` across mounts, symbolic links,
//! trailing slashes, and a search-permission check on every directory.

use crate::vfs::cred::{Cred, MAY_EXEC};
use crate::vfs::dentry::Dentry;
use crate::vfs::mount::Location;
use crate::vfs::types::{Errno, FileKind, Result, NAME_MAX, PATH_MAX, SYMLOOP_MAX};
use crate::vfs::Vfs;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// The `umask` of a fresh context.
pub const DEFAULT_UMASK: u32 = 0o022;

/// What a process brings to a path: identity, root and working directory.
#[derive(Clone)]
pub struct Ctx {
    pub cred: Cred,
    pub umask: u32,
    pub root: Location,
    pub cwd: Location,
}

impl Ctx {
    /// `path` as seen from the working directory.
    pub fn path<'a, P: AsRef<[u8]> + ?Sized>(&'a self, path: &'a P) -> PathAt<'a> {
        PathAt {
            dir: &self.cwd,
            path: path.as_ref(),
        }
    }
}

/// A path and the directory it starts from when relative (`openat` style).
#[derive(Clone, Copy)]
pub struct PathAt<'a> {
    pub dir: &'a Location,
    pub path: &'a [u8],
}

/// The first component of `path` and what follows it, from its slash on.
fn split_first(path: &[u8]) -> (&[u8], &[u8]) {
    let from = path.iter().position(|&b| b != b'/').unwrap_or(path.len());
    let path = &path[from..];
    let to = path.iter().position(|&b| b == b'/').unwrap_or(path.len());
    path.split_at(to)
}

/// The final component of a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Last {
    Name(Vec<u8>),
    Dot,
    DotDot,
    /// The path was nothing but slashes.
    Root,
}

impl Last {
    fn parse(component: &[u8]) -> Last {
        match component {
            b"." => Last::Dot,
            b".." => Last::DotDot,
            name => Last::Name(name.to_vec()),
        }
    }
}

/// A path walked up to, and not including, its final component.
pub struct Parent {
    pub dir: Location,
    pub last: Last,
    /// The path ended in a slash: it has to name a directory.
    pub slash: bool,
}

fn check_length(path: &[u8]) -> Result<()> {
    if path.is_empty() {
        Err(Errno::ENOENT)
    } else if path.len() >= PATH_MAX {
        Err(Errno::ENAMETOOLONG)
    } else {
        Ok(())
    }
}

impl Vfs {
    /// Walk to the directory holding the last component of `at`. `links`
    /// counts the symbolic links followed by the whole request.
    ///
    /// No recursion, so that a chain of links cannot run the kernel stack
    /// down: a link met on the way is replaced by its target in front of the
    /// pieces still to walk, which together stay under `PATH_MAX`.
    pub(crate) fn walk_parent(
        &self,
        ctx: &Ctx,
        at: PathAt<'_>,
        links: &mut usize,
    ) -> Result<Parent> {
        check_length(at.path)?;
        let mut dir = self.start(ctx, at.dir, at.path);
        let mut rest = at.path.to_vec();
        loop {
            let (first, tail) = split_first(&rest);
            let last = if first.is_empty() {
                Last::Root
            } else {
                Last::parse(first)
            };
            if tail.iter().all(|&b| b == b'/') {
                if !first.is_empty() {
                    self.require_search(ctx, &dir)?;
                }
                let slash = rest.ends_with(b"/");
                return Ok(Parent { dir, last, slash });
            }
            let through = Parent {
                dir,
                last,
                slash: true,
            };
            let used = rest.len() - tail.len();
            dir = self.descend(ctx, through, &mut rest, used, links)?;
        }
    }

    /// Step into a component that is not the last: `rest` loses it, or gains
    /// the target of the link it names. Returns where to go on from.
    fn descend(
        &self,
        ctx: &Ctx,
        through: Parent,
        rest: &mut Vec<u8>,
        used: usize,
        links: &mut usize,
    ) -> Result<Location> {
        let found = self.step(ctx, &through)?;
        let inode = found.inode()?;
        if inode.kind() == FileKind::Symlink {
            let mut target = self.link_target(&found, links)?;
            let from = self.start(ctx, &through.dir, &target);
            target.extend_from_slice(&rest[used..]);
            check_length(&target)?;
            *rest = target;
            Ok(from)
        } else if inode.is_dir() {
            rest.drain(..used);
            Ok(found)
        } else {
            Err(Errno::ENOTDIR)
        }
    }

    /// Where `path`, met in `dir`, starts.
    fn start(&self, ctx: &Ctx, dir: &Location, path: &[u8]) -> Location {
        if path.first() == Some(&b'/') {
            self.mounts.top(ctx.root.clone())
        } else {
            dir.clone()
        }
    }

    /// The target of the symbolic link `link`, counted against the limit.
    fn link_target(&self, link: &Location, links: &mut usize) -> Result<Vec<u8>> {
        *links += 1;
        if *links > SYMLOOP_MAX {
            return Err(Errno::ELOOP);
        }
        let inode = link.inode()?;
        let target = inode.ops.readlink(inode)?;
        check_length(&target)?;
        Ok(target)
    }

    fn require_search(&self, ctx: &Ctx, dir: &Location) -> Result<()> {
        let inode = dir.inode()?;
        if !inode.is_dir() {
            return Err(Errno::ENOTDIR);
        }
        ctx.cred.access(&inode.attr(), MAY_EXEC)
    }

    /// Take the last step, following a symbolic link found there if `follow`
    /// is set or the path ended in a slash.
    pub(crate) fn finish(
        &self,
        ctx: &Ctx,
        mut parent: Parent,
        follow: bool,
        links: &mut usize,
    ) -> Result<Location> {
        loop {
            let found = self.step(ctx, &parent)?;
            let inode = found.inode()?;
            if inode.kind() == FileKind::Symlink && (follow || parent.slash) {
                let slash = parent.slash;
                parent = self.follow(ctx, &parent.dir, &found, links)?;
                parent.slash |= slash;
                continue;
            }
            if parent.slash && !inode.is_dir() {
                return Err(Errno::ENOTDIR);
            }
            return Ok(found);
        }
    }

    /// Walk the target of the symbolic link `link`, found in `dir`.
    pub(crate) fn follow(
        &self,
        ctx: &Ctx,
        dir: &Location,
        link: &Location,
        links: &mut usize,
    ) -> Result<Parent> {
        let target = self.link_target(link, links)?;
        let at = PathAt { dir, path: &target };
        self.walk_parent(ctx, at, links)
    }

    fn step(&self, ctx: &Ctx, parent: &Parent) -> Result<Location> {
        let dir = &parent.dir;
        match &parent.last {
            Last::Root => Ok(dir.clone()),
            Last::Dot => {
                self.require_search(ctx, dir)?;
                Ok(dir.clone())
            }
            Last::DotDot => {
                self.require_search(ctx, dir)?;
                Ok(self.mounts.parent(dir, &ctx.root))
            }
            Last::Name(name) => {
                self.require_search(ctx, dir)?;
                let dentry = self.lookup(dir, name)?;
                let mnt = dir.mnt.clone();
                Ok(self.mounts.top(Location { mnt, dentry }))
            }
        }
    }

    /// The dentry of `name` in `dir`, negative if there is no such file.
    fn lookup(&self, dir: &Location, name: &[u8]) -> Result<Arc<Dentry>> {
        if let Some(found) = self.dcache.get(&dir.dentry, name) {
            if dir.mnt.fs.revalidate(&found) {
                return Ok(found);
            }
        }
        let inode = dir.inode()?;
        let _io = inode.io.lock();
        self.lookup_locked(dir, name)
    }

    /// As `lookup`, for a caller that holds the directory's I/O lock.
    pub(crate) fn lookup_locked(&self, dir: &Location, name: &[u8]) -> Result<Arc<Dentry>> {
        if name.len() > NAME_MAX {
            return Err(Errno::ENAMETOOLONG);
        }
        let known = self.dcache.get(&dir.dentry, name);
        if let Some(found) = &known {
            if dir.mnt.fs.revalidate(found) {
                return Ok(found.clone());
            }
        }
        let inode = dir.inode()?;
        let child = match inode.ops.lookup(inode, name) {
            Ok(child) => Some(child),
            Err(Errno::ENOENT) => None,
            Err(e) => return Err(e),
        };
        // The same file under the same name stays the same dentry, so that
        // mounts and directory identity hold.
        let same = |old: &Arc<Dentry>| match (old.inode(), &child) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        match known.filter(same) {
            Some(old) => Ok(old),
            None => Ok(self.dcache.add(&dir.dentry, name, child)),
        }
    }

    /// Resolve `at` to an existing file.
    ///
    /// # Errors
    /// The `errno` Linux gives for the same path.
    pub fn resolve(&self, ctx: &Ctx, at: PathAt<'_>, follow: bool) -> Result<Location> {
        let mut links = 0;
        let parent = self.walk_parent(ctx, at, &mut links)?;
        self.finish(ctx, parent, follow, &mut links)
    }

    /// The absolute path of `at` as seen under `ctx.root`.
    ///
    /// # Errors
    /// `ENOENT` when `at` was removed.
    pub fn path_of(&self, ctx: &Ctx, at: &Location) -> Result<Vec<u8>> {
        let mut names = Vec::new();
        let mut here = at.clone();
        while !here.same_place(&ctx.root) {
            if here.dentry.is_unlinked() {
                return Err(Errno::ENOENT);
            }
            let up = self.mounts.parent(&here, &ctx.root);
            if up.same_place(&here) {
                break;
            }
            names.push(self.name_of(here));
            here = up;
        }
        let mut path = Vec::new();
        for name in names.iter().rev() {
            path.push(b'/');
            path.extend_from_slice(name);
        }
        if path.is_empty() {
            path.push(b'/');
        }
        Ok(path)
    }

    /// The name under which `at` appears in its parent, through the mounts
    /// it is the root of.
    fn name_of(&self, at: Location) -> Vec<u8> {
        self.mounts.covered(at).dentry.name()
    }
}
