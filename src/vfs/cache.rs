//! The page cache: one LRU over the pages of all disk-backed inodes with a
//! byte limit, the list of dirty inodes, and write-back.
//!
//! Pages themselves live in their inode's mapping. The cache lock is a leaf:
//! it is never held while another lock is taken.

use crate::sync::spinlock::Spinlock;
use crate::vfs::inode::Inode;
use crate::vfs::page::{FrameSource, Page, PageCounts, PageFrame, PAGE_SIZE};
use crate::vfs::types::{Clock, Errno, Result};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// Default limit: this fraction of the memory free at start-up.
const FREE_MEMORY_DIVISOR: u64 = 4;
/// Writers start writing back above this share of the limit, in percent.
const DIRTY_PERCENT: u64 = 20;
/// Write-back by share stops once dirty pages are below this, in percent.
const BACKGROUND_PERCENT: u64 = 10;
/// Dirty pages older than this are written back by [`PageCache::writeback_expired`].
pub const DIRTY_EXPIRE_NS: u64 = 30_000_000_000;
/// How long balancing stops writing after the device failed.
pub const WRITE_BACKOFF_NS: u64 = 5_000_000_000;
/// Pages given up at once when the frame source runs dry.
const RECLAIM_BATCH: u64 = 32;

struct CacheState {
    /// Oldest first: stamp to (inode, page index).
    lru: BTreeMap<u64, (Weak<Inode>, u64)>,
    next_stamp: u64,
    /// Inodes with dirty pages. The reference keeps them, and their data,
    /// alive until written back.
    dirty: BTreeMap<(u64, u64), (u64, Arc<Inode>)>,
}

/// The page cache shared by the disk-backed file systems.
pub struct PageCache {
    frames: Box<dyn FrameSource>,
    clock: Arc<dyn Clock>,
    limit_pages: u64,
    pub(crate) counts: Arc<PageCounts>,
    state: Spinlock<CacheState>,
    /// Balancing does not write before this time.
    retry_after: AtomicU64,
}

impl PageCache {
    /// A cache limited to a quarter of the free memory.
    pub fn new(frames: Box<dyn FrameSource>, clock: Arc<dyn Clock>) -> Arc<Self> {
        let limit = frames.free_bytes() / FREE_MEMORY_DIVISOR;
        Self::with_limit(frames, clock, limit)
    }

    /// A cache holding at most `limit_bytes` of clean and dirty pages.
    pub fn with_limit(
        frames: Box<dyn FrameSource>,
        clock: Arc<dyn Clock>,
        limit_bytes: u64,
    ) -> Arc<Self> {
        Arc::new(PageCache {
            frames,
            clock,
            limit_pages: (limit_bytes / PAGE_SIZE as u64).max(1),
            counts: Arc::new(PageCounts::default()),
            state: Spinlock::new(CacheState {
                lru: BTreeMap::new(),
                next_stamp: 1,
                dirty: BTreeMap::new(),
            }),
            retry_after: AtomicU64::new(0),
        })
    }

    /// Pages the cache may hold.
    pub fn limit_pages(&self) -> u64 {
        self.limit_pages
    }

    pub fn now(&self) -> u64 {
        self.clock.now_ns()
    }

    /// Pages of disk-backed inodes currently held.
    pub fn resident_pages(&self) -> u64 {
        self.counts.resident.load(Ordering::Relaxed)
    }

    pub fn dirty_pages(&self) -> u64 {
        self.counts.dirty.load(Ordering::Relaxed)
    }

    /// Entries in the LRU list; equals the resident pages that are cached.
    pub fn listed_pages(&self) -> usize {
        self.state.lock().lru.len()
    }

    /// A zeroed page counted against `counts`, evicting clean pages if the
    /// frame source is empty.
    ///
    /// Only clean pages are evicted: callers hold an inode's I/O lock, under
    /// which nothing can be written back.
    pub(crate) fn alloc_page(&self, counts: Arc<PageCounts>) -> Result<Page> {
        let frame = self.alloc_frame()?;
        counts.resident.fetch_add(1, Ordering::Relaxed);
        Ok(Page::new(frame, counts))
    }

    /// As `alloc_page`, for a page already counted in `counts`; the count is
    /// given back on failure.
    pub(crate) fn alloc_reserved(&self, counts: Arc<PageCounts>) -> Result<Page> {
        match self.alloc_frame() {
            Ok(frame) => Ok(Page::new(frame, counts)),
            Err(e) => {
                counts.resident.fetch_sub(1, Ordering::Relaxed);
                Err(e)
            }
        }
    }

    fn alloc_frame(&self) -> Result<Box<dyn PageFrame>> {
        let frame = match self.frames.alloc() {
            Some(frame) => frame,
            None => {
                self.evict_until(self.resident_pages().saturating_sub(RECLAIM_BATCH));
                self.frames.alloc().ok_or(Errno::ENOMEM)?
            }
        };
        Ok(frame)
    }

    /// Mark `page` of `inode` most recently used.
    pub(crate) fn touch(&self, inode: &Inode, index: u64, page: &Page) {
        let mut state = self.state.lock();
        if page.pins.load(Ordering::Relaxed) > 0 {
            return;
        }
        let stamp = state.next_stamp;
        state.next_stamp += 1;
        let old = page.stamp.swap(stamp, Ordering::Relaxed);
        state.lru.remove(&old);
        state.lru.insert(stamp, (inode.me.clone(), index));
    }

    /// Take a pinned page off the LRU list: it cannot be evicted.
    pub(crate) fn pin(&self, page: &Page) {
        let mut state = self.state.lock();
        page.pins.fetch_add(1, Ordering::Relaxed);
        state.lru.remove(&page.stamp.swap(0, Ordering::Relaxed));
    }

    /// Returns true when the last pin went.
    pub(crate) fn unpin(&self, page: &Page) -> bool {
        let _state = self.state.lock();
        page.pins.fetch_sub(1, Ordering::Relaxed) == 1
    }

    /// Take pages that left their mapping off the LRU list.
    pub(crate) fn forget<'a>(&self, pages: impl Iterator<Item = &'a Arc<Page>>) {
        let mut state = self.state.lock();
        for page in pages {
            state.lru.remove(&page.stamp.swap(0, Ordering::Relaxed));
        }
    }

    /// Note that `inode` has dirty pages. The caller holds its I/O lock.
    pub(crate) fn add_dirty(&self, inode: &Inode) {
        let Some(strong) = inode.me.upgrade() else {
            return;
        };
        let now = self.now();
        let mut state = self.state.lock();
        state
            .dirty
            .entry((inode.dev(), inode.ino()))
            .or_insert((now, strong));
    }

    /// Note that `inode` has no dirty pages left.
    pub(crate) fn remove_dirty(&self, inode: &Inode) {
        let entry = self.state.lock().dirty.remove(&(inode.dev(), inode.ino()));
        // Dropped here, with the lock released: it may be the last reference.
        drop(entry);
    }

    /// Dirty inodes, the longest dirty first; `dev` limits them to one volume.
    fn dirty_inodes(&self, dev: Option<u64>) -> Vec<Arc<Inode>> {
        let mut found: Vec<(u64, Arc<Inode>)> = self
            .state
            .lock()
            .dirty
            .iter()
            .filter(|((d, _), _)| dev.is_none_or(|wanted| wanted == *d))
            .map(|(_, (since, inode))| (*since, inode.clone()))
            .collect();
        found.sort_by_key(|(since, _)| *since);
        found.into_iter().map(|(_, inode)| inode).collect()
    }

    /// Evict clean, unpinned pages, oldest first, until at most `target`
    /// pages are resident or every listed page has been looked at.
    pub(crate) fn evict_until(&self, target: u64) {
        let mut budget = self.listed_pages();
        while budget > 0 && self.resident_pages() > target {
            budget -= 1;
            let Some((stamp, (weak, index))) = self.state.lock().lru.pop_first() else {
                return;
            };
            if let Some(inode) = weak.upgrade() {
                if !inode.drop_clean_page(index, stamp) {
                    self.keep_page(&inode, index, stamp);
                }
            }
        }
    }

    /// Put a page that could not be evicted back at the young end.
    fn keep_page(&self, inode: &Inode, index: u64, stamp: u64) {
        let page = inode.mapping.pages.lock().get(&index).cloned();
        if let Some(page) = page.filter(|p| p.stamp.load(Ordering::Relaxed) == stamp) {
            self.touch(inode, index, &page);
        }
    }

    /// Keep the cache within its limits. Call with no inode I/O lock held:
    /// it writes other inodes back.
    pub fn balance(&self) {
        let share = |percent: u64| self.limit_pages * percent / 100;
        if self.dirty_pages() > share(DIRTY_PERCENT) {
            self.write_down_to(share(BACKGROUND_PERCENT));
        }
        self.evict_until(self.limit_pages);
        if self.writing_can_make_room() {
            self.write_down_to(0);
            self.evict_until(self.limit_pages);
        }
    }

    /// Whether the cache is over its limit and could get under it by writing:
    /// not when the pages that cannot leave at all already fill it.
    fn writing_can_make_room(&self) -> bool {
        let resident = self.resident_pages();
        let pinned = resident.saturating_sub(self.listed_pages() as u64);
        resident > self.limit_pages && pinned < self.limit_pages && self.dirty_pages() > 0
    }

    /// Write inodes back until at most `target` pages are dirty. Failures are
    /// recorded on the inode and reported by its `fsync`; after one, writing
    /// pauses so that a failing device is not retried on every user write.
    fn write_down_to(&self, target: u64) {
        if self.now() < self.retry_after.load(Ordering::Relaxed) {
            return;
        }
        for inode in self.dirty_inodes(None) {
            if self.dirty_pages() <= target {
                return;
            }
            if inode.has_dirty_pages() && inode.writeback(u64::MAX).is_err() {
                let retry = self.now().saturating_add(WRITE_BACKOFF_NS);
                self.retry_after.store(retry, Ordering::Relaxed);
                return;
            }
        }
    }

    /// Write back the pages that have been dirty for [`DIRTY_EXPIRE_NS`].
    pub fn writeback_expired(&self) {
        let Some(cutoff) = self.now().checked_sub(DIRTY_EXPIRE_NS) else {
            return;
        };
        for inode in self.dirty_inodes(None) {
            // A failure is kept on the inode for `fsync`.
            let _ = inode.writeback(cutoff);
        }
    }

    /// Write back every dirty page of volume `dev`.
    ///
    /// # Errors
    /// The first write-back that failed; the pages stay dirty.
    pub fn sync_dev(&self, dev: u64) -> Result<()> {
        let mut first = Ok(());
        for inode in self.dirty_inodes(Some(dev)) {
            // Reports this pass only: the files that have it open still hear.
            first = first.and(inode.writeback(u64::MAX));
        }
        first
    }
}
