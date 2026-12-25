//! The plain model: a tree of nodes in a vector, no caches, no permissions.
//! It gives errors in the order Linux does.

use super::ops::{Op, Outcome, World, PADDING, SLOTS};
use crate::vfs::open::flags::*;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

const ENOENT: i32 = 2;
const EBADF: i32 = 9;
const EBUSY: i32 = 16;
const EEXIST: i32 = 17;
const ENOTDIR: i32 = 20;
const EISDIR: i32 = 21;
const EINVAL: i32 = 22;
const ENOTEMPTY: i32 = 39;
const ELOOP: i32 = 40;
const EPERM: i32 = 1;

type Res<T> = Result<T, i32>;

enum Body {
    /// Entries and the parent directory.
    Dir(BTreeMap<String, usize>, usize),
    File(Vec<u8>),
    Link(String),
}

struct Node {
    body: Body,
    nlink: u64,
}

#[derive(Clone, Copy)]
struct Handle {
    node: usize,
    offset: u64,
    flags: u32,
}

/// The directory, last component and trailing slash of a walked path.
struct Parent {
    dir: usize,
    last: String,
    slash: bool,
}

impl Parent {
    fn name(&self, otherwise: i32) -> Res<&str> {
        match self.last.as_str() {
            "." | ".." => Err(otherwise),
            name => Ok(name),
        }
    }
}

pub struct Reference {
    nodes: Vec<Node>,
    sandbox: usize,
    open: [Option<Handle>; SLOTS],
}

impl Reference {
    pub fn new() -> Self {
        let top = Node {
            body: Body::Dir(BTreeMap::new(), 0),
            nlink: 2,
        };
        let mut model = Reference {
            nodes: vec![top],
            sandbox: 0,
            open: [None; SLOTS],
        };
        for name in PADDING {
            let dir = Body::Dir(BTreeMap::new(), model.sandbox);
            model.sandbox = model.add(model.sandbox, name, dir);
        }
        model
    }

    fn entries(&self, dir: usize) -> Res<&BTreeMap<String, usize>> {
        match &self.nodes[dir].body {
            Body::Dir(entries, _) => Ok(entries),
            _ => Err(ENOTDIR),
        }
    }

    fn entries_mut(&mut self, dir: usize) -> &mut BTreeMap<String, usize> {
        match &mut self.nodes[dir].body {
            Body::Dir(entries, _) => entries,
            _ => unreachable!("walked to a directory"),
        }
    }

    fn is_dir(&self, node: usize) -> bool {
        matches!(self.nodes[node].body, Body::Dir(..))
    }

    fn parent_of(&self, dir: usize) -> usize {
        match self.nodes[dir].body {
            Body::Dir(_, parent) => parent,
            _ => unreachable!("only directories have parents"),
        }
    }

    fn is_within(&self, mut node: usize, ancestor: usize) -> bool {
        loop {
            if node == ancestor {
                return true;
            }
            if node == 0 {
                return false;
            }
            node = self.parent_of(node);
        }
    }

    fn lookup(&self, dir: usize, name: &str) -> Res<Option<usize>> {
        let entries = self.entries(dir)?;
        Ok(match name {
            "." => Some(dir),
            ".." => Some(self.parent_of(dir)),
            _ => entries.get(name).copied(),
        })
    }

    fn walk(&self, from: usize, path: &str, links: &mut usize) -> Res<Parent> {
        let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let last = parts.pop().expect("generated paths have a component");
        let mut dir = from;
        for part in parts {
            dir = self.finish(dir, part, true, true, links)?;
        }
        self.entries(dir)?;
        Ok(Parent {
            dir,
            last: last.to_string(),
            slash: path.ends_with('/'),
        })
    }

    fn finish(
        &self,
        dir: usize,
        name: &str,
        slash: bool,
        follow: bool,
        links: &mut usize,
    ) -> Res<usize> {
        let node = self.lookup(dir, name)?.ok_or(ENOENT)?;
        if let Body::Link(target) = &self.nodes[node].body {
            if follow || slash {
                *links += 1;
                if *links > 40 {
                    return Err(ELOOP);
                }
                let at = self.walk(dir, target, links)?;
                return self.finish(at.dir, &at.last, slash || at.slash, follow, links);
            }
        }
        if slash && !self.is_dir(node) {
            return Err(ENOTDIR);
        }
        Ok(node)
    }

    fn parent(&self, path: &str) -> Res<Parent> {
        self.walk(self.sandbox, path, &mut 0)
    }

    fn resolve(&self, path: &str, follow: bool) -> Res<usize> {
        let mut links = 0;
        let at = self.walk(self.sandbox, path, &mut links)?;
        self.finish(at.dir, &at.last, at.slash, follow, &mut links)
    }

    fn add(&mut self, dir: usize, name: &str, body: Body) -> usize {
        let is_dir = matches!(body, Body::Dir(..));
        let nlink = if is_dir { 2 } else { 1 };
        self.nodes.push(Node { body, nlink });
        let node = self.nodes.len() - 1;
        self.entries_mut(dir).insert(name.to_string(), node);
        self.nodes[dir].nlink += u64::from(is_dir);
        node
    }

    /// Take `name`, which names `node`, out of `dir`.
    fn remove(&mut self, dir: usize, name: &str, node: usize) {
        self.entries_mut(dir).remove(name);
        if self.is_dir(node) {
            self.nodes[dir].nlink -= 1;
            self.nodes[node].nlink = 0;
        } else {
            self.nodes[node].nlink -= 1;
        }
    }

    /// The free name at `path`, for something about to be created.
    fn vacant(&self, path: &str, directory: bool) -> Res<Parent> {
        let at = self.parent(path)?;
        let name = at.name(EEXIST)?;
        if self.lookup(at.dir, name)?.is_some() {
            return Err(EEXIST);
        }
        if at.slash && !directory {
            return Err(ENOENT);
        }
        Ok(at)
    }

    fn mkdir(&mut self, path: &str) -> Res<Outcome> {
        let at = self.vacant(path, true)?;
        let dir = Body::Dir(BTreeMap::new(), at.dir);
        self.add(at.dir, &at.last, dir);
        Ok(Outcome::Done)
    }

    fn symlink(&mut self, target: &str, path: &str) -> Res<Outcome> {
        let at = self.vacant(path, false)?;
        self.add(at.dir, &at.last, Body::Link(target.to_string()));
        Ok(Outcome::Done)
    }

    fn link(&mut self, old: &str, new: &str) -> Res<Outcome> {
        let node = self.resolve(old, false)?;
        let at = self.vacant(new, false)?;
        if self.is_dir(node) {
            return Err(EPERM);
        }
        self.entries_mut(at.dir).insert(at.last.clone(), node);
        self.nodes[node].nlink += 1;
        Ok(Outcome::Done)
    }

    fn rmdir(&mut self, path: &str) -> Res<Outcome> {
        let at = self.parent(path)?;
        let name = match at.last.as_str() {
            "." => return Err(EINVAL),
            ".." => return Err(ENOTEMPTY),
            name => name,
        };
        let node = self.lookup(at.dir, name)?.ok_or(ENOENT)?;
        if !self.entries(node)?.is_empty() {
            return Err(ENOTEMPTY);
        }
        self.remove(at.dir, name, node);
        Ok(Outcome::Done)
    }

    fn unlink(&mut self, path: &str) -> Res<Outcome> {
        let at = self.parent(path)?;
        let name = at.name(EISDIR)?;
        let node = self.lookup(at.dir, name)?.ok_or(ENOENT)?;
        if self.is_dir(node) {
            return Err(EISDIR);
        }
        if at.slash {
            return Err(ENOTDIR);
        }
        self.remove(at.dir, name, node);
        Ok(Outcome::Done)
    }

    fn rename(&mut self, old: &str, new: &str) -> Res<Outcome> {
        let (from, to) = (self.parent(old)?, self.parent(new)?);
        let (old_name, new_name) = (from.name(EBUSY)?, to.name(EBUSY)?);
        let node = self.lookup(from.dir, old_name)?.ok_or(ENOENT)?;
        let target = self.lookup(to.dir, new_name)?;
        if !self.is_dir(node) && (from.slash || to.slash) {
            return Err(ENOTDIR);
        }
        if self.is_dir(node) && self.is_within(to.dir, node) {
            return Err(EINVAL);
        }
        if target.is_some_and(|t| self.is_dir(t) && self.is_within(from.dir, t)) {
            return Err(ENOTEMPTY);
        }
        if target == Some(node) {
            return Ok(Outcome::Done);
        }
        if let Some(target) = target {
            self.replace(node, to.dir, new_name, target)?;
        }
        self.move_node(node, (from.dir, old_name), (to.dir, new_name));
        Ok(Outcome::Done)
    }

    /// Remove the target of a rename of `node`, if it may be replaced.
    fn replace(&mut self, node: usize, dir: usize, name: &str, target: usize) -> Res<()> {
        match (self.is_dir(node), self.is_dir(target)) {
            (true, false) => return Err(ENOTDIR),
            (false, true) => return Err(EISDIR),
            (true, true) if !self.entries(target)?.is_empty() => return Err(ENOTEMPTY),
            _ => {}
        }
        self.remove(dir, name, target);
        Ok(())
    }

    fn move_node(&mut self, node: usize, from: (usize, &str), to: (usize, &str)) {
        self.entries_mut(from.0).remove(from.1);
        self.entries_mut(to.0).insert(to.1.to_string(), node);
        if let Body::Dir(_, parent) = &mut self.nodes[node].body {
            *parent = to.0;
            self.nodes[from.0].nlink -= 1;
            self.nodes[to.0].nlink += 1;
        }
    }

    fn stat_of(&self, node: usize) -> Outcome {
        let node = &self.nodes[node];
        let (mode, size) = match &node.body {
            Body::Dir(..) => (0o040755, 0),
            Body::File(data) => (0o100644, data.len()),
            Body::Link(target) => (0o120777, target.len()),
        };
        Outcome::Stat(mode, node.nlink, size as u64)
    }

    /// The file `O_CREAT` leads to, made if it does not exist.
    fn create(&mut self, path: &str, flags: u32) -> Res<(usize, bool)> {
        let mut links = 0;
        let mut at = self.walk(self.sandbox, path, &mut links)?;
        loop {
            let name = at.name(if flags & O_EXCL != 0 { EEXIST } else { EISDIR })?;
            if at.slash {
                return Err(EISDIR);
            }
            let Some(node) = self.lookup(at.dir, name)? else {
                let file = Body::File(Vec::new());
                return Ok((self.add(at.dir, &at.last, file), true));
            };
            if flags & O_EXCL != 0 {
                return Err(EEXIST);
            }
            match &self.nodes[node].body {
                Body::Link(target) if flags & O_NOFOLLOW == 0 => {
                    links += 1;
                    if links > 40 {
                        return Err(ELOOP);
                    }
                    at = self.walk(at.dir, target, &mut links)?;
                }
                Body::Dir(..) => return Err(EISDIR),
                _ => return Ok((node, false)),
            }
        }
    }

    /// The checks and truncation for a file that was there before.
    fn open_existing(&mut self, node: usize, flags: u32) -> Res<()> {
        if flags & O_DIRECTORY != 0 && !self.is_dir(node) {
            return Err(ENOTDIR);
        }
        if matches!(self.nodes[node].body, Body::Link(_)) {
            return Err(ELOOP);
        }
        let writes = flags & O_ACCMODE != O_RDONLY || flags & O_TRUNC != 0;
        match &mut self.nodes[node].body {
            Body::Dir(..) if writes => Err(EISDIR),
            Body::File(data) if flags & O_TRUNC != 0 => {
                data.clear();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn open(&mut self, slot: usize, path: &str, flags: u32) -> Res<Outcome> {
        if flags & O_CREAT != 0 && flags & O_DIRECTORY != 0 {
            return Err(EINVAL);
        }
        let (node, created) = if flags & O_CREAT != 0 {
            self.create(path, flags)?
        } else {
            (self.resolve(path, flags & O_NOFOLLOW == 0)?, false)
        };
        if !created {
            self.open_existing(node, flags)?;
        }
        self.open[slot] = Some(Handle {
            node,
            offset: 0,
            flags,
        });
        Ok(Outcome::Done)
    }

    fn handle(&self, slot: usize) -> Res<Handle> {
        self.open[slot].ok_or(EBADF)
    }

    fn read(&self, handle: Handle, at: u64, len: usize) -> Res<Vec<u8>> {
        if handle.flags & O_ACCMODE == O_WRONLY {
            return Err(EBADF);
        }
        let Body::File(data) = &self.nodes[handle.node].body else {
            return Err(EISDIR);
        };
        let start = (at as usize).min(data.len());
        let end = start.saturating_add(len).min(data.len());
        Ok(data[start..end].to_vec())
    }

    /// Write and return the offset behind the data.
    fn write(&mut self, handle: Handle, at: u64, byte: u8, len: usize) -> Res<u64> {
        if handle.flags & O_ACCMODE == O_RDONLY {
            return Err(EBADF);
        }
        let Body::File(data) = &mut self.nodes[handle.node].body else {
            return Err(EISDIR);
        };
        let at = if handle.flags & O_APPEND != 0 {
            data.len()
        } else {
            at as usize
        };
        if len > 0 {
            data.resize(data.len().max(at + len), 0);
            data[at..at + len].fill(byte);
        }
        Ok((at + len) as u64)
    }

    fn seek(&mut self, slot: usize, offset: i64, whence: u8) -> Res<Outcome> {
        let handle = self.handle(slot)?;
        let Body::File(data) = &self.nodes[handle.node].body else {
            return Ok(Outcome::Done);
        };
        let base = [0, handle.offset, data.len() as u64][whence as usize];
        let target = base as i64 + offset;
        if target < 0 {
            return Err(EINVAL);
        }
        self.open[slot] = Some(Handle {
            offset: target as u64,
            ..handle
        });
        Ok(Outcome::Num(target as u64))
    }

    fn ftruncate(&mut self, slot: usize, size: u64) -> Res<Outcome> {
        let handle = self.handle(slot)?;
        match &mut self.nodes[handle.node].body {
            Body::File(data) if handle.flags & O_ACCMODE != O_RDONLY => {
                data.resize(size as usize, 0);
                Ok(Outcome::Done)
            }
            _ => Err(EINVAL),
        }
    }

    fn name_op(&mut self, op: &Op) -> Res<Outcome> {
        match op {
            Op::Mkdir(p) => self.mkdir(p),
            Op::Rmdir(p) => self.rmdir(p),
            Op::Unlink(p) => self.unlink(p),
            Op::Rename(a, b) => self.rename(a, b),
            Op::Link(a, b) => self.link(a, b),
            Op::Symlink(target, p) => self.symlink(target, p),
            Op::Readlink(p) => match &self.nodes[self.resolve(p, false)?].body {
                Body::Link(target) => Ok(Outcome::Data(target.clone().into_bytes())),
                _ => Err(EINVAL),
            },
            Op::Stat(p, follow) => Ok(self.stat_of(self.resolve(p, *follow)?)),
            Op::Readdir(p) => {
                let entries = self.entries(self.resolve(p, true)?)?;
                let names = entries.keys().map(|k| k.clone().into_bytes());
                Ok(Outcome::Names(names.collect()))
            }
            Op::Chmod(..) | Op::Chown(..) | Op::Utimes(..) | Op::Truncate(..) => {
                unreachable!("not generated for the model")
            }
            _ => self.file_op(op),
        }
    }

    fn file_op(&mut self, op: &Op) -> Res<Outcome> {
        match op {
            Op::Open(slot, path, flags) => self.open(*slot, path, *flags),
            Op::Close(s) => self.open[*s].take().map(|_| Outcome::Done).ok_or(EBADF),
            Op::Read(s, len) => {
                let handle = self.handle(*s)?;
                let data = self.read(handle, handle.offset, *len)?;
                let offset = handle.offset + data.len() as u64;
                self.open[*s] = Some(Handle { offset, ..handle });
                Ok(Outcome::Data(data))
            }
            Op::Write(s, byte, len) => {
                let handle = self.handle(*s)?;
                let end = self.write(handle, handle.offset, *byte, *len)?;
                if *len > 0 {
                    self.open[*s] = Some(Handle {
                        offset: end,
                        ..handle
                    });
                }
                Ok(Outcome::Num(*len as u64))
            }
            Op::Pread(s, at, len) => self.read(self.handle(*s)?, *at, *len).map(Outcome::Data),
            Op::Pwrite(s, at, byte, len) => {
                self.write(self.handle(*s)?, *at, *byte, *len)?;
                Ok(Outcome::Num(*len as u64))
            }
            Op::Seek(s, offset, whence) => self.seek(*s, *offset, *whence),
            Op::Ftruncate(s, size) => self.ftruncate(*s, *size),
            Op::Fstat(s) => Ok(self.stat_of(self.handle(*s)?.node)),
            _ => unreachable!("handled by the callers"),
        }
    }
}

impl World for Reference {
    fn apply(&mut self, op: &Op) -> Outcome {
        self.name_op(op).unwrap_or_else(Outcome::Err)
    }
}
