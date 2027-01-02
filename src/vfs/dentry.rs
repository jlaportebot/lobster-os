//! The name tree and its cache. A [`Dentry`] is one name in one directory,
//! pointing at an inode or, for a cached failed lookup, at nothing.
//!
//! A dentry that anything references stays in the cache, so a directory has
//! only one dentry while it is in use: a rename then moves the working
//! directories and open files below it along.

use crate::sync::spinlock::Spinlock;
use crate::vfs::inode::Inode;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

struct Position {
    parent: Option<Arc<Dentry>>,
    name: Vec<u8>,
}

/// One name in the tree of one volume.
pub struct Dentry {
    id: u64,
    position: Spinlock<Position>,
    inode: Option<Arc<Inode>>,
    unlinked: AtomicBool,
}

impl Dentry {
    fn build(parent: Option<Arc<Dentry>>, name: &[u8], inode: Option<Arc<Inode>>) -> Arc<Dentry> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Arc::new(Dentry {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            position: Spinlock::new(Position {
                parent,
                name: name.to_vec(),
            }),
            inode,
            unlinked: AtomicBool::new(false),
        })
    }

    /// The top of a volume.
    pub fn root(inode: Arc<Inode>) -> Arc<Dentry> {
        Self::build(None, b"", Some(inode))
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// The inode named, or `None` for a name known not to exist.
    pub fn inode(&self) -> Option<&Arc<Inode>> {
        self.inode.as_ref()
    }

    pub fn parent(&self) -> Option<Arc<Dentry>> {
        self.position.lock().parent.clone()
    }

    pub fn name(&self) -> Vec<u8> {
        self.position.lock().name.clone()
    }

    /// Whether the name was removed while still referenced.
    pub fn is_unlinked(&self) -> bool {
        self.unlinked.load(Ordering::Acquire)
    }

    /// Whether this is `ancestor` or lies anywhere below it.
    pub fn is_within(self: &Arc<Self>, ancestor: &Arc<Dentry>) -> bool {
        let mut at = Some(self.clone());
        while let Some(dentry) = at {
            if Arc::ptr_eq(&dentry, ancestor) {
                return true;
            }
            at = dentry.parent();
        }
        false
    }
}

impl Drop for Dentry {
    /// Releases a long chain of parents in a loop: dropping them recursively
    /// would take a stack frame per path component.
    fn drop(&mut self) {
        let mut next = self.position.lock().parent.take();
        while let Some(parent) = next.and_then(Arc::into_inner) {
            next = parent.position.lock().parent.take();
        }
    }
}

/// Names one insertion looks at while shrinking, so that many names in use do
/// not make every insertion walk the whole cache under the lock.
const SHRINK_SCAN: usize = 16;

type Key = (u64, Vec<u8>);

struct Entry {
    stamp: u64,
    /// Device of the parent, to drop a volume's names when it is unmounted.
    dev: u64,
    dentry: Arc<Dentry>,
}

#[derive(Default)]
struct Names {
    map: BTreeMap<Key, Entry>,
    lru: BTreeMap<u64, Key>,
    next_stamp: u64,
}

impl Names {
    fn put(&mut self, key: Key, dev: u64, dentry: Arc<Dentry>) -> Option<Entry> {
        self.next_stamp += 1;
        let stamp = self.next_stamp;
        self.lru.insert(stamp, key.clone());
        let old = self.map.insert(key, Entry { stamp, dev, dentry });
        if let Some(entry) = &old {
            self.lru.remove(&entry.stamp);
        }
        old
    }

    fn take(&mut self, key: &Key) -> Option<Entry> {
        let entry = self.map.remove(key)?;
        self.lru.remove(&entry.stamp);
        Some(entry)
    }

    fn take_children(&mut self, parent: u64) -> Vec<Entry> {
        let range = (parent, Vec::new())..(parent + 1, Vec::new());
        let keys: Vec<Key> = self.map.range(range).map(|(k, _)| k.clone()).collect();
        keys.iter().filter_map(|key| self.take(key)).collect()
    }

    /// Remove the oldest unreferenced names until at most `limit` are left.
    fn shrink(&mut self, limit: usize, removed: &mut Vec<Entry>) {
        let mut budget = self.map.len().min(SHRINK_SCAN);
        while self.map.len() > limit && budget > 0 {
            budget -= 1;
            let Some((_, key)) = self.lru.pop_first() else {
                return;
            };
            let Some(entry) = self.map.remove(&key) else {
                continue;
            };
            if Arc::strong_count(&entry.dentry) == 1 {
                removed.push(entry);
            } else {
                self.put(key, entry.dev, entry.dentry);
            }
        }
    }
}

/// The bounded name cache. Its lock is a leaf; entries are dropped after it
/// is released, because dropping one may free an inode.
pub struct DentryCache {
    names: Spinlock<Names>,
    limit: usize,
}

impl DentryCache {
    pub fn new(limit: usize) -> Self {
        DentryCache {
            names: Spinlock::new(Names::default()),
            limit,
        }
    }

    pub fn len(&self) -> usize {
        self.names.lock().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, parent: &Dentry, name: &[u8]) -> Option<Arc<Dentry>> {
        let key = (parent.id, name.to_vec());
        let mut names = self.names.lock();
        let entry = names.take(&key)?;
        let found = entry.dentry.clone();
        names.put(key, entry.dev, entry.dentry);
        Some(found)
    }

    /// A new dentry for `name` in `parent`, taking the place of any other.
    /// Names looked up in a removed directory are not remembered: they would
    /// keep it alive.
    pub fn add(&self, parent: &Arc<Dentry>, name: &[u8], inode: Option<Arc<Inode>>) -> Arc<Dentry> {
        let dev = parent.inode().map_or(0, |i| i.dev());
        let dentry = Dentry::build(Some(parent.clone()), name, inode);
        if !parent.is_unlinked() {
            let mut removed = Vec::new();
            let old = {
                let mut names = self.names.lock();
                let old = names.put((parent.id, name.to_vec()), dev, dentry.clone());
                names.shrink(self.limit, &mut removed);
                old
            };
            drop((old, removed));
        }
        dentry
    }

    /// Forget `name` in `parent` because the file system removed it, and
    /// with a directory every name remembered below it.
    pub fn unlink(&self, parent: &Dentry, name: &[u8]) {
        let (entry, below) = {
            let mut names = self.names.lock();
            let entry = names.take(&(parent.id, name.to_vec()));
            let below = entry.as_ref().map(|e| {
                e.dentry.unlinked.store(true, Ordering::Release);
                names.take_children(e.dentry.id)
            });
            (entry, below)
        };
        drop((below, entry));
    }

    /// Move `dentry` to `name` in `parent`, following a rename.
    pub fn move_to(&self, dentry: &Arc<Dentry>, parent: &Arc<Dentry>, name: &[u8]) {
        let dev = parent.inode().map_or(0, |i| i.dev());
        let old_key = {
            let position = dentry.position.lock();
            position
                .parent
                .as_ref()
                .map(|p| (p.id, position.name.clone()))
        };
        let old_parent = {
            let mut position = dentry.position.lock();
            position.name = name.to_vec();
            position.parent.replace(parent.clone())
        };
        let replaced = {
            let mut names = self.names.lock();
            // The old name may meanwhile belong to another dentry (exchange).
            let stale = old_key.filter(|key| {
                names
                    .map
                    .get(key)
                    .is_some_and(|e| Arc::ptr_eq(&e.dentry, dentry))
            });
            let taken = stale.and_then(|key| names.take(&key));
            let put = names.put((parent.id, name.to_vec()), dev, dentry.clone());
            (taken, put)
        };
        drop((old_parent, replaced));
    }

    /// Drop every name of volume `dev` that nothing holds. Leaves go first,
    /// which frees their directories for the next round.
    pub fn purge(&self, dev: u64) {
        loop {
            let removed = self.take_unused(dev);
            if removed.is_empty() {
                return;
            }
            drop(removed);
        }
    }

    fn take_unused(&self, dev: u64) -> Vec<Entry> {
        let mut names = self.names.lock();
        let keys: Vec<Key> = names
            .map
            .iter()
            .filter(|(_, e)| e.dev == dev && Arc::strong_count(&e.dentry) == 1)
            .map(|(key, _)| key.clone())
            .collect();
        keys.iter().filter_map(|key| names.take(key)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_in_use_do_not_make_an_insertion_walk_the_cache() {
        let mut names = Names::default();
        let root = Dentry::build(None, b"", None);
        let held: Vec<_> = (0..100u8)
            .map(|i| {
                let dentry = Dentry::build(Some(root.clone()), &[i], None);
                names.put((root.id, alloc::vec![i]), 0, dentry.clone());
                dentry
            })
            .collect();
        let before = names.next_stamp;
        names.shrink(4, &mut Vec::new());
        assert!(names.next_stamp - before <= SHRINK_SCAN as u64);
        assert_eq!(names.map.len(), held.len());
    }
}
