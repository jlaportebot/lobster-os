//! tmpfs directories: names with stable `readdir` cookies, link counts, and
//! the operations that change entries.

use super::{Body, TmpNode};
use crate::sync::spinlock::Spinlock;
use crate::vfs::inode::{DirEntry, Inode, RenameMode, FIRST_COOKIE};
use crate::vfs::types::{Errno, Result};
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

#[derive(Default)]
struct Entries {
    cookies: BTreeMap<Vec<u8>, u64>,
    by_cookie: BTreeMap<u64, (Vec<u8>, Arc<Inode>)>,
    last_cookie: u64,
}

impl Entries {
    fn get(&self, name: &[u8]) -> Option<Arc<Inode>> {
        let cookie = self.cookies.get(name)?;
        self.by_cookie.get(cookie).map(|(_, inode)| inode.clone())
    }

    /// Set `name` to `inode`, keeping the cookie of an existing entry.
    fn put(&mut self, name: &[u8], inode: Arc<Inode>) -> Option<Arc<Inode>> {
        let cookie = match self.cookies.get(name) {
            Some(&cookie) => cookie,
            None => {
                self.last_cookie = self.last_cookie.max(FIRST_COOKIE) + 1;
                self.cookies.insert(name.to_vec(), self.last_cookie);
                self.last_cookie
            }
        };
        let old = self.by_cookie.insert(cookie, (name.to_vec(), inode));
        old.map(|(_, inode)| inode)
    }

    fn remove(&mut self, name: &[u8]) -> Option<Arc<Inode>> {
        let cookie = self.cookies.remove(name)?;
        self.by_cookie.remove(&cookie).map(|(_, inode)| inode)
    }
}

/// The contents of one directory. The lock is held only to read or change
/// the maps, never while another directory's is taken.
pub(super) struct DirNode {
    entries: Spinlock<Entries>,
}

impl DirNode {
    pub(super) fn new() -> Self {
        DirNode {
            entries: Spinlock::new(Entries::default()),
        }
    }

    pub(super) fn get(&self, name: &[u8]) -> Result<Arc<Inode>> {
        self.entries.lock().get(name).ok_or(Errno::ENOENT)
    }

    fn put(&self, name: &[u8], inode: Arc<Inode>) {
        let old = self.entries.lock().put(name, inode);
        drop(old);
    }

    fn remove(&self, name: &[u8]) -> Result<Arc<Inode>> {
        self.entries.lock().remove(name).ok_or(Errno::ENOENT)
    }

    fn is_empty(&self) -> bool {
        self.entries.lock().cookies.is_empty()
    }

    pub(super) fn list(&self, after: u64, emit: &mut dyn FnMut(DirEntry<'_>) -> bool) {
        let entries = self.entries.lock();
        let rest = entries.by_cookie.range(after.saturating_add(1)..);
        for (&cookie, (name, inode)) in rest {
            let entry = DirEntry {
                name,
                ino: inode.ino(),
                kind: inode.kind(),
                cookie,
            };
            if !emit(entry) {
                return;
            }
        }
    }

    /// Take every entry out, for tearing the file system down.
    pub(super) fn drain(&self) -> Vec<Arc<Inode>> {
        let entries = core::mem::take(&mut *self.entries.lock());
        entries.by_cookie.into_values().map(|(_, i)| i).collect()
    }
}

fn dir_of(inode: &Inode) -> Result<&DirNode> {
    inode
        .ops()
        .as_any()
        .downcast_ref::<TmpNode>()
        .ok_or(Errno::EXDEV)?
        .dir()
}

/// Add `delta` to an inode's link count and stamp the change.
fn links(inode: &Inode, delta: i32, now: u64) {
    inode.update_attr(|attr| {
        attr.nlink = attr.nlink.saturating_add_signed(delta);
        attr.ctime = now;
    });
}

/// The link counts after the name `gone` of `inode` disappeared from `dir`.
fn forget_link(dir: &Inode, inode: &Inode, now: u64) {
    if inode.is_dir() {
        links(dir, -1, now);
        inode.update_attr(|attr| {
            attr.nlink = 0;
            attr.ctime = now;
        });
    } else {
        links(inode, -1, now);
    }
}

/// `inode` moved from `from` to `to`: a directory takes its `..` with it.
fn reparent(inode: &Inode, from: &Inode, to: &Inode, now: u64) {
    if inode.is_dir() && from.ino() != to.ino() {
        links(from, -1, now);
        links(to, 1, now);
    }
    inode.update_attr(|attr| attr.ctime = now);
}

impl TmpNode {
    pub(super) fn dir(&self) -> Result<&DirNode> {
        match &self.body {
            Body::Directory(dir) => Ok(dir),
            _ => Err(Errno::ENOTDIR),
        }
    }

    fn now(&self) -> u64 {
        self.shared.cache.now()
    }

    /// Enter a new inode made by `make` under `name`.
    pub(super) fn add(
        &self,
        dir: &Inode,
        name: &[u8],
        make: impl FnOnce() -> Result<Arc<Inode>>,
    ) -> Result<Arc<Inode>> {
        let entries = self.dir()?;
        if entries.get(name).is_ok() {
            return Err(Errno::EEXIST);
        }
        let inode = make()?;
        entries.put(name, inode.clone());
        if inode.is_dir() {
            links(dir, 1, self.now());
        }
        dir.touch_modified();
        Ok(inode)
    }

    pub(super) fn link_entry(&self, dir: &Inode, name: &[u8], target: &Arc<Inode>) -> Result<()> {
        let entries = self.dir()?;
        if entries.get(name).is_ok() {
            return Err(Errno::EEXIST);
        }
        entries.put(name, target.clone());
        links(target, 1, self.now());
        dir.touch_modified();
        Ok(())
    }

    pub(super) fn unlink_entry(&self, dir: &Inode, name: &[u8]) -> Result<()> {
        let inode = self.dir()?.remove(name)?;
        forget_link(dir, &inode, self.now());
        dir.touch_modified();
        Ok(())
    }

    pub(super) fn rmdir_entry(&self, dir: &Inode, name: &[u8]) -> Result<()> {
        let victim = self.dir()?.get(name)?;
        if !dir_of(&victim)?.is_empty() {
            return Err(Errno::ENOTEMPTY);
        }
        self.unlink_entry(dir, name)
    }

    pub(super) fn rename_entry(
        &self,
        old: (&Inode, &[u8]),
        new: (&Inode, &[u8]),
        mode: RenameMode,
    ) -> Result<()> {
        let source = dir_of(old.0)?.get(old.1)?;
        let target = dir_of(new.0)?.get(new.1).ok();
        match (mode, target) {
            (RenameMode::Exchange, Some(target)) => self.exchange(old, new, source, target),
            (RenameMode::Exchange, None) => Err(Errno::ENOENT),
            (RenameMode::NoReplace, Some(_)) => Err(Errno::EEXIST),
            (_, target) => self.move_entry(old, new, source, target),
        }
    }

    fn move_entry(
        &self,
        old: (&Inode, &[u8]),
        new: (&Inode, &[u8]),
        source: Arc<Inode>,
        target: Option<Arc<Inode>>,
    ) -> Result<()> {
        let now = self.now();
        if let Some(target) = &target {
            if target.is_dir() && !dir_of(target)?.is_empty() {
                return Err(Errno::ENOTEMPTY);
            }
            forget_link(new.0, target, now);
        }
        dir_of(old.0)?.remove(old.1)?;
        dir_of(new.0)?.put(new.1, source.clone());
        reparent(&source, old.0, new.0, now);
        old.0.touch_modified();
        new.0.touch_modified();
        Ok(())
    }

    fn exchange(
        &self,
        old: (&Inode, &[u8]),
        new: (&Inode, &[u8]),
        source: Arc<Inode>,
        target: Arc<Inode>,
    ) -> Result<()> {
        let now = self.now();
        dir_of(old.0)?.put(old.1, target.clone());
        dir_of(new.0)?.put(new.1, source.clone());
        reparent(&source, old.0, new.0, now);
        reparent(&target, new.0, old.0, now);
        old.0.touch_modified();
        new.0.touch_modified();
        Ok(())
    }
}
