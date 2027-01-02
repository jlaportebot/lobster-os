//! Creating, removing, renaming and listing entries. Each step is committed
//! and, where the order matters, followed by a barrier.

use super::dir::{self, file_type, Dir, Found};
use super::layout::{RawInode, INDEX_FL, LINK_MAX};
use super::map::Mapper;
use super::ops::{is_fast_link, number};
use super::volume::{Node, Shared, Stage, Volume};
use crate::vfs::inode::{DirEntry, Inode, NewNode, RenameMode, FIRST_COOKIE};
use crate::vfs::types::{Attr, Errno, FileKind, Result};
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Blocks a new entry may take: a directory block with its tables, and the
/// block of a new directory or long symlink.
const CREATE_BLOCKS: u64 = 8;

/// Inodes used by an operation. They are dropped after the volume lock is
/// released, because dropping the last reference takes it.
pub type Held = Vec<Arc<Inode>>;

/// What to create.
#[derive(Clone, Copy)]
pub enum New<'a> {
    Node(FileKind, u64),
    Symlink(&'a [u8]),
}

fn links(inode: &Inode, delta: i32) {
    let now = inode.cache.now();
    inode.update_attr(|attr| {
        attr.nlink = attr.nlink.saturating_add_signed(delta);
        attr.ctime = now;
    });
}

impl Volume {
    /// Run `run` on the entries of `dir`, then give the inode its new size.
    pub fn with_dir<T>(
        &mut self,
        dir: &Inode,
        run: impl FnOnce(&mut Dir<'_>) -> Result<T>,
    ) -> Result<T> {
        let ino = number(dir);
        self.node(ino)?;
        let node = self.nodes.get_mut(&ino).ok_or(Errno::EIO)?;
        let mut view = Dir {
            disk: &mut self.disk,
            raw: &mut node.raw,
            index: &mut node.index,
            size: dir.size(),
        };
        let out = run(&mut view);
        let size = view.size;
        dir.update_attr(|attr| attr.size = size);
        out
    }

    /// Change the entries of `dir` and note that it changed.
    fn edit_dir<T>(
        &mut self,
        dir: &Inode,
        run: impl FnOnce(&mut Dir<'_>) -> Result<T>,
    ) -> Result<T> {
        let raw = &mut self.node(number(dir))?.raw;
        // Changing entries does not maintain a hash index.
        raw.set_flags(raw.flags() & !INDEX_FL);
        dir.touch_modified();
        self.with_dir(dir, run)
    }

    fn require_absent(&mut self, dir: &Inode, name: &[u8]) -> Result<()> {
        match self.with_dir(dir, |d| d.find(name)) {
            Ok(_) => Err(Errno::EEXIST),
            Err(Errno::ENOENT) => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub fn create(
        &mut self,
        fs: &Arc<Shared>,
        dir: &Inode,
        name: &[u8],
        new: NewNode,
        what: New<'_>,
        held: &mut Held,
    ) -> Result<Arc<Inode>> {
        self.begin()?;
        self.require_live(dir)?;
        self.require_absent(dir, name)?;
        let (kind, rdev) = match what {
            New::Node(kind, rdev) => (kind, rdev),
            New::Symlink(target) if target.len() < self.disk.block_size() => (FileKind::Symlink, 0),
            New::Symlink(_) => return Err(Errno::ENAMETOOLONG),
        };
        let is_dir = kind == FileKind::Directory;
        if is_dir && dir.attr().nlink >= LINK_MAX {
            return Err(Errno::EMLINK);
        }
        self.disk.require_space(CREATE_BLOCKS)?;
        let group = (number(dir) - 1) / self.disk.sb.inodes_per_group();
        let ino = self.disk.alloc_inode(group as usize, is_dir)?;
        let mut attr = Attr::new(kind, new.mode, new.uid, new.gid, fs.cache.now());
        attr.rdev = rdev;
        self.clear_slot(ino)?;
        self.nodes.insert(ino, Node::new(RawInode::zeroed()));
        if let New::Symlink(target) = what {
            attr.size = target.len() as u64;
            self.write_link(ino, target)?;
        }
        if is_dir {
            attr.size = self.disk.block_size() as u64;
            self.first_dir_block(ino, number(dir))?;
            links(dir, 1);
            self.put_inode(dir, Stage::Early)?;
        }
        let inode = fs.build(ino, attr);
        held.push(inode.clone());
        self.put_inode(&inode, Stage::Early)?;
        self.edit_dir(dir, |d| d.insert(name, ino, file_type(kind)))?;
        self.put_inode(dir, Stage::Late)?;
        self.disk.store.commit()?;
        Ok(inode)
    }

    /// Nothing is added to a directory that has been removed.
    fn require_live(&mut self, dir: &Inode) -> Result<()> {
        match dir.attr().nlink {
            0 => Err(Errno::ENOENT),
            _ => Ok(()),
        }
    }

    /// Zero a whole record slot, which may be longer than what is interpreted.
    fn clear_slot(&mut self, ino: u32) -> Result<()> {
        let (block, at) = self.disk.inode_position(ino)?;
        let len = self.disk.sb.inode_size();
        self.disk.store.edit(block, at, len, |out| out.fill(0))
    }

    fn write_link(&mut self, ino: u32, target: &[u8]) -> Result<()> {
        let node = self.nodes.get_mut(&ino).ok_or(Errno::EIO)?;
        if is_fast_link(target.len()) {
            node.raw.set_inline_data(target);
            return Ok(());
        }
        let (block, _) = Mapper::new(&mut self.disk, &mut node.raw, 0).map(0)?;
        let mut data = alloc::vec![0; self.disk.block_size()];
        data[..target.len()].copy_from_slice(target);
        self.disk.store.write_data(block, &data)
    }

    fn first_dir_block(&mut self, ino: u32, parent: u32) -> Result<()> {
        let size = self.disk.block_size();
        let node = self.nodes.get_mut(&ino).ok_or(Errno::EIO)?;
        let (block, _) = Mapper::new(&mut self.disk, &mut node.raw, 0).map(0)?;
        let kind = file_type(FileKind::Directory);
        let dot = dir::encode(ino, 12, b".", kind);
        let dotdot = dir::encode(parent, size - 12, b"..", kind);
        let mut data = alloc::vec![0; size].into_boxed_slice();
        data[..dot.len()].copy_from_slice(&dot);
        data[12..12 + dotdot.len()].copy_from_slice(&dotdot);
        self.disk.store.replace(block, data)
    }

    pub fn link(&mut self, dir: &Inode, name: &[u8], target: &Arc<Inode>) -> Result<()> {
        self.require_live(dir)?;
        self.require_absent(dir, name)?;
        if target.attr().nlink >= LINK_MAX {
            return Err(Errno::EMLINK);
        }
        self.disk.require_space(CREATE_BLOCKS)?;
        links(target, 1);
        self.put_inode(target, Stage::Early)?;
        let kind = file_type(target.kind());
        self.edit_dir(dir, |d| d.insert(name, number(target), kind))?;
        self.put_inode(dir, Stage::Late)?;
        self.disk.store.commit()
    }

    /// Commit, and do not go on before the device has it.
    fn settle(&mut self) -> Result<()> {
        self.disk.store.commit()?;
        self.disk.store.barrier()
    }

    /// The inode behind `name`, also kept in `held`.
    fn entry(
        &mut self,
        fs: &Arc<Shared>,
        dir: &Inode,
        name: &[u8],
        held: &mut Held,
    ) -> Result<Arc<Inode>> {
        let found: Found = self.with_dir(dir, |d| d.find(name))?;
        let inode = fs.inode(self, found.ino)?;
        held.push(inode.clone());
        Ok(inode)
    }

    fn require_empty(&mut self, victim: &Inode) -> Result<()> {
        match self.with_dir(victim, |d| d.is_empty())? {
            true => Ok(()),
            false => Err(Errno::ENOTEMPTY),
        }
    }

    pub fn remove(
        &mut self,
        fs: &Arc<Shared>,
        dir: &Inode,
        name: &[u8],
        is_dir: bool,
        held: &mut Held,
    ) -> Result<()> {
        let victim = self.entry(fs, dir, name, held)?;
        if is_dir {
            self.require_empty(&victim)?;
        }
        self.edit_dir(dir, |d| d.remove(name))?;
        self.settle()?;
        self.drop_link(dir, &victim)?;
        self.put_inode(dir, Stage::Early)?;
        self.disk.store.commit()
    }

    /// Take away the link of an entry that is gone from the device.
    fn drop_link(&mut self, dir: &Inode, victim: &Inode) -> Result<()> {
        if victim.is_dir() {
            links(dir, -1);
            links(victim, -(victim.attr().nlink as i32));
        } else {
            links(victim, -1);
        }
        self.put_inode(victim, Stage::Early)?;
        if victim.attr().nlink == 0 {
            self.orphan_add(victim.ino() as u32)?;
        }
        Ok(())
    }

    pub fn rename(
        &mut self,
        fs: &Arc<Shared>,
        (old_dir, old): (&Inode, &[u8]),
        (new_dir, new): (&Inode, &[u8]),
        mode: RenameMode,
        held: &mut Held,
    ) -> Result<()> {
        // As on Linux, ext2 cannot swap two names.
        if mode == RenameMode::Exchange {
            return Err(Errno::EINVAL);
        }
        self.require_live(new_dir)?;
        let exists = match self.with_dir(new_dir, |d| d.find(new)) {
            Ok(_) if mode == RenameMode::NoReplace => return Err(Errno::EEXIST),
            Ok(_) => true,
            Err(Errno::ENOENT) => false,
            Err(e) => return Err(e),
        };
        // Only a new name may need a block.
        if !exists {
            self.disk.require_space(CREATE_BLOCKS)?;
        }
        let source = self.entry(fs, old_dir, old, held)?;
        let victim = match exists {
            true => Some(self.entry(fs, new_dir, new, held)?),
            false => None,
        };
        if victim.as_ref().is_some_and(|v| v.ino() == source.ino()) {
            return Ok(());
        }
        if let Some(victim) = victim.as_ref().filter(|v| v.is_dir()) {
            self.require_empty(victim)?;
        }
        let moving = source.is_dir() && old_dir.ino() != new_dir.ino();
        // Count the new links before they exist: a count may be too high
        // after a cut, never too low.
        links(&source, 1);
        self.put_inode(&source, Stage::Early)?;
        if moving {
            links(new_dir, 1);
            self.put_inode(new_dir, Stage::Early)?;
        }
        self.settle()?;
        self.point(new_dir, new, &source, victim.is_some())?;
        self.settle()?;
        if moving {
            let parent = number(new_dir);
            let kind = file_type(FileKind::Directory);
            self.with_dir(&source, |d| d.retarget(b"..", parent, kind))?;
        }
        self.edit_dir(old_dir, |d| d.remove(old))?;
        self.settle()?;
        links(&source, -1);
        self.put_inode(&source, Stage::Early)?;
        if moving {
            links(old_dir, -1);
        }
        self.put_inode(old_dir, Stage::Early)?;
        if let Some(victim) = &victim {
            self.drop_link(new_dir, victim)?;
        }
        self.put_inode(new_dir, Stage::Early)?;
        self.disk.store.commit()
    }

    /// Make `name` in `dir` lead to `inode`, replacing what it led to.
    fn point(&mut self, dir: &Inode, name: &[u8], inode: &Inode, exists: bool) -> Result<()> {
        let (ino, kind) = (number(inode), file_type(inode.kind()));
        if exists {
            self.edit_dir(dir, |d| d.retarget(name, ino, kind))?;
            return self.put_inode(dir, Stage::Early);
        }
        self.edit_dir(dir, |d| d.insert(name, ino, kind))?;
        self.put_inode(dir, Stage::Late)
    }

    /// Entries after `cookie`, which is past the position of the last one.
    pub fn list(
        &mut self,
        dir: &Inode,
        cookie: u64,
        emit: &mut dyn FnMut(DirEntry<'_>) -> bool,
    ) -> Result<()> {
        let size = self.disk.block_size() as u64;
        let after = cookie.max(FIRST_COOKIE) - FIRST_COOKIE;
        for lblock in after / size..dir.size() / size {
            let block = self.with_dir(dir, |d| d.block_at(lblock as u32))?;
            let data: Vec<u8> = self.disk.store.block(block)?.to_vec();
            for record in dir::records(&data) {
                let r = record?;
                // A record's cookie is its end.
                let next = lblock * size + (r.pos + r.len) as u64 + FIRST_COOKIE;
                let dots = r.name == b"." || r.name == b"..";
                if r.ino == 0 || dots || lblock * size + (r.pos as u64) < after {
                    continue;
                }
                let kind = match dir::kind_of(r.file_type) {
                    Some(kind) => kind,
                    None => self.node(r.ino)?.raw.kind()?,
                };
                let entry = DirEntry {
                    name: r.name,
                    ino: u64::from(r.ino),
                    kind,
                    cookie: next,
                };
                if !emit(entry) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}
