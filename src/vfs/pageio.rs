//! File data through the page cache: read with read-ahead, write, truncate
//! and write-back, all as methods of [`Inode`].

use crate::vfs::inode::{Backing, Inode};
use crate::vfs::page::{Page, PageData, PAGE_SIZE};
use crate::vfs::types::{Errno, FileKind, Result};
use crate::vfs::userbuf::{UserSink, UserSource};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Range;
use core::sync::atomic::Ordering;

/// First read-ahead window, in pages.
const READ_AHEAD_START: u64 = 4;
/// Largest read-ahead window, in pages.
const READ_AHEAD_MAX: u64 = 32;
/// Most pages handed to one `write_pages` call.
const WRITE_RUN_MAX: usize = 32;

/// Sequential-access detector of one open file.
#[derive(Debug, Default, Clone, Copy)]
pub struct ReadAhead {
    /// Offset at which the next sequential read starts.
    next_offset: u64,
    /// Pages to fetch beyond the request.
    window: u64,
}

impl ReadAhead {
    /// The window for a read of `len` bytes at `offset`: it doubles while
    /// reads follow each other and closes on a jump.
    fn advance(&mut self, offset: u64, len: u64) -> u64 {
        self.window = if offset == self.next_offset {
            (self.window * 2).clamp(READ_AHEAD_START, READ_AHEAD_MAX)
        } else {
            0
        };
        self.next_offset = offset.saturating_add(len);
        self.window
    }
}

/// Rounds without progress before a copy gives up: the memory was faulted in
/// and still could not be touched.
const MAX_STALLS: u32 = 2;
/// What a hole of a memory file reads as.
static ZEROES: [u8; PAGE_SIZE] = [0; PAGE_SIZE];

/// How far one round of copying under the lock got.
struct Round {
    copied: usize,
    /// It stopped at memory that has to be faulted in again.
    faulted: bool,
}

/// One page-bounded piece of a byte range.
struct Chunk {
    index: u64,
    /// Offset inside the page.
    start: usize,
    len: usize,
    /// Offset inside the caller's buffer.
    done: usize,
}

fn chunks(offset: u64, len: usize) -> impl Iterator<Item = Chunk> {
    let mut done = 0;
    core::iter::from_fn(move || {
        if done >= len {
            return None;
        }
        let at = offset + done as u64;
        let start = (at % PAGE_SIZE as u64) as usize;
        let chunk = Chunk {
            index: at / PAGE_SIZE as u64,
            start,
            len: (PAGE_SIZE - start).min(len - done),
            done,
        };
        done += chunk.len;
        Some(chunk)
    })
}

/// The count of a copy that stopped, or why it did when nothing was copied.
fn some_or(done: usize, error: Errno) -> Result<usize> {
    if done > 0 {
        Ok(done)
    } else {
        Err(error)
    }
}

/// A page held for a mapping: it is not evicted, and not listed for eviction,
/// until this is dropped.
pub struct PinnedPage {
    page: Arc<Page>,
    inode: Arc<Inode>,
    index: u64,
}

impl core::ops::Deref for PinnedPage {
    type Target = Arc<Page>;

    fn deref(&self) -> &Arc<Page> {
        &self.page
    }
}

impl Drop for PinnedPage {
    fn drop(&mut self) {
        let inode = &self.inode;
        if inode.is_memory_backed() || !inode.cache.unpin(&self.page) {
            return;
        }
        let held = inode.cached(self.index);
        if held.is_some_and(|p| Arc::ptr_eq(&p, &self.page)) {
            inode.cache.touch(inode, self.index, &self.page);
        }
    }
}

impl Inode {
    fn require_data(&self) -> Result<()> {
        match self.kind() {
            FileKind::Regular => Ok(()),
            FileKind::Directory => Err(Errno::EISDIR),
            _ => Err(Errno::EINVAL),
        }
    }

    fn cached(&self, index: u64) -> Option<Arc<Page>> {
        self.mapping.pages.lock().get(&index).cloned()
    }

    /// A new page for this mapping. A memory file system over its limit or
    /// out of memory has no space left.
    fn new_page(&self) -> Result<Page> {
        match &self.mapping.backing {
            Backing::Disk => self.cache.alloc_page(self.cache.counts.clone()),
            Backing::Memory { counts, max_pages } => {
                if !counts.reserve(*max_pages) {
                    return Err(Errno::ENOSPC);
                }
                self.cache
                    .alloc_reserved(counts.clone())
                    .map_err(|_| Errno::ENOSPC)
            }
        }
    }

    /// The first offset from `offset` on that has a page (`data`) or lacks
    /// one.
    pub(crate) fn next_page_boundary(&self, offset: u64, data: bool) -> Option<u64> {
        let size = PAGE_SIZE as u64;
        let pages = self.mapping.pages.lock();
        let mut held = pages.range(offset / size..).map(|(&index, _)| index);
        let index = if data {
            held.next()?
        } else {
            let mut hole = offset / size;
            while held.next() == Some(hole) {
                hole += 1;
            }
            hole
        };
        Some(offset.max(index.saturating_mul(size)))
    }

    /// The page at `index`, reading it in if `fill` is set. The caller holds
    /// the I/O lock. The returned reference pins the page.
    fn page_locked(&self, index: u64, fill: bool) -> Result<Arc<Page>> {
        if let Some(page) = self.cached(index) {
            if !self.is_memory_backed() {
                self.cache.touch(self, index, &page);
            }
            return Ok(page);
        }
        let page = self.load_page(index, fill)?;
        self.insert_page(index, &page);
        Ok(page)
    }

    /// A new page for `index`, not yet part of the mapping.
    fn load_page(&self, index: u64, fill: bool) -> Result<Arc<Page>> {
        let page = self.new_page()?;
        if fill && !self.is_memory_backed() {
            page.write(|data| self.ops.read_page(self, index, data))?;
        }
        Ok(Arc::new(page))
    }

    fn insert_page(&self, index: u64, page: &Arc<Page>) {
        self.mapping.pages.lock().insert(index, page.clone());
        if !self.is_memory_backed() {
            self.cache.touch(self, index, page);
        }
    }

    /// The page at `index` for mapping into a process, pinned while the
    /// result lives.
    ///
    /// # Errors
    /// `ENXIO` when the page lies wholly past the end of the file.
    pub fn page(&self, index: u64) -> Result<PinnedPage> {
        self.require_data()?;
        let _io = self.io.lock();
        if index >= self.size().div_ceil(PAGE_SIZE as u64) {
            return Err(Errno::ENXIO);
        }
        let page = self.page_locked(index, true)?;
        let inode = self.me.upgrade().ok_or(Errno::ENOENT)?;
        if !self.is_memory_backed() {
            self.cache.pin(&page);
        }
        Ok(PinnedPage { page, inode, index })
    }

    /// Note that the page at `index` was changed through a shared mapping.
    pub fn mark_page_dirty(&self, index: u64) {
        let _io = self.io.lock();
        if let Some(page) = self.cached(index) {
            self.dirty_page(&page);
        }
    }

    fn dirty_page(&self, page: &Page) {
        if !self.is_memory_backed() {
            page.set_dirty(self.cache.now());
            self.cache.add_dirty(self);
        }
    }

    /// Remove page `index` if it is still the clean, unpinned page that was
    /// listed under `stamp`.
    pub(crate) fn drop_clean_page(&self, index: u64, stamp: u64) -> bool {
        let mut pages = self.mapping.pages.lock();
        let removable = pages.get(&index).is_some_and(|page| {
            Arc::strong_count(page) == 1
                && !page.is_dirty()
                && page.stamp.load(Ordering::Relaxed) == stamp
        });
        let removed = removable.then(|| pages.remove(&index));
        drop(pages);
        removed.is_some()
    }

    /// Read at `offset` into `buf`; returns the bytes read, 0 at the end.
    ///
    /// # Errors
    /// The device error, if nothing was read before it.
    pub fn read_at(&self, offset: u64, buf: &mut [u8], ahead: &mut ReadAhead) -> Result<usize> {
        self.read_to(offset, buf, ahead)
    }

    /// As [`Inode::read_at`], into memory that may fault.
    ///
    /// # Errors
    /// Also `EFAULT`, if nothing could be stored.
    pub fn read_to<B: UserSink + ?Sized>(
        &self,
        offset: u64,
        buf: &mut B,
        ahead: &mut ReadAhead,
    ) -> Result<usize> {
        self.require_data()?;
        let (mut done, mut stalls) = (0, 0);
        loop {
            let round = buf.fault_in(done..buf.size()).and_then(|()| {
                let _io = self.io.lock();
                let left = self.size().saturating_sub(offset);
                let end = left.min(buf.size() as u64) as usize;
                let round = self.copy_out(offset, buf, done..end)?;
                if !round.faulted {
                    self.read_ahead(offset, done + round.copied, ahead);
                }
                Ok(round)
            });
            match round {
                Ok(round) => {
                    done += round.copied;
                    stalls = if round.copied == 0 { stalls + 1 } else { 0 };
                    if !round.faulted {
                        break;
                    }
                    if stalls >= MAX_STALLS {
                        return some_or(done, Errno::EFAULT);
                    }
                }
                Err(e) => return some_or(done, e),
            }
        }
        self.cache.balance();
        Ok(done)
    }

    fn copy_out<B: UserSink + ?Sized>(
        &self,
        offset: u64,
        buf: &mut B,
        range: Range<usize>,
    ) -> Result<Round> {
        let mut copied = 0;
        for chunk in chunks(offset + range.start as u64, range.len()) {
            let at = range.start + chunk.done;
            let n = if self.is_memory_backed() && self.cached(chunk.index).is_none() {
                buf.copy_out(at, &ZEROES[..chunk.len])
            } else {
                match self.page_locked(chunk.index, true) {
                    Ok(page) => {
                        page.read(|data| buf.copy_out(at, &data[chunk.start..][..chunk.len]))
                    }
                    Err(e) if at == 0 => return Err(e),
                    Err(_) => break,
                }
            };
            copied += n;
            if n < chunk.len {
                return Ok(Round {
                    copied,
                    faulted: true,
                });
            }
        }
        Ok(Round {
            copied,
            faulted: false,
        })
    }

    /// Fetch the pages that follow a sequential read. Failures are left for
    /// the read that needs the page.
    fn read_ahead(&self, offset: u64, len: usize, ahead: &mut ReadAhead) {
        let window = ahead.advance(offset, len as u64);
        if len == 0 || self.is_memory_backed() {
            return;
        }
        let next = (offset + len as u64).div_ceil(PAGE_SIZE as u64);
        let end = self.size().div_ceil(PAGE_SIZE as u64);
        for index in next..end.min(next + window) {
            if self.page_locked(index, true).is_err() {
                return;
            }
        }
    }

    /// Write `buf` at `offset`, extending the file if needed.
    ///
    /// # Errors
    /// `EFBIG` past the largest file size; `ENOSPC` or a device error when
    /// not a single byte could be written. Otherwise the short count.
    pub fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize> {
        self.write_from(Some(offset), buf).map(|(_, n)| n)
    }

    /// Write `buf` at the end of the file, atomically with respect to other
    /// writers. Returns the offset written at and the count.
    ///
    /// # Errors
    /// As [`Inode::write_at`].
    pub fn append(&self, buf: &[u8]) -> Result<(u64, usize)> {
        self.write_from(None, buf)
    }

    /// Write from memory that may fault, at `offset` or, for `None`, at the
    /// end. Returns where it wrote and the count. An append that faults half
    /// way stays short, so that it remains one piece.
    ///
    /// # Errors
    /// As [`Inode::write_at`], and `EFAULT` if nothing could be read.
    pub fn write_from<B: UserSource + ?Sized>(
        &self,
        offset: Option<u64>,
        buf: &B,
    ) -> Result<(u64, usize)> {
        self.require_data()?;
        let (mut start, mut done, mut stalls) = (offset.unwrap_or(0), 0, 0);
        let result = loop {
            let round = buf.fault_in(done..buf.size()).and_then(|()| {
                let _io = self.io.lock();
                if offset.is_none() && done == 0 {
                    start = self.size();
                }
                self.write_round(start + done as u64, buf, done)
            });
            match round {
                Ok(round) => {
                    done += round.copied;
                    stalls = if round.copied == 0 { stalls + 1 } else { 0 };
                    let keep_whole = offset.is_none() && done > 0;
                    if !round.faulted || keep_whole {
                        break Ok((start, done));
                    }
                    if stalls >= MAX_STALLS {
                        break some_or(done, Errno::EFAULT).map(|n| (start, n));
                    }
                }
                Err(e) => break some_or(done, e).map(|n| (start, n)),
            }
        };
        self.cache.balance();
        result
    }

    /// Copy `buf` from `from` on to `offset`, under the I/O lock.
    fn write_round<B: UserSource + ?Sized>(
        &self,
        offset: u64,
        buf: &B,
        from: usize,
    ) -> Result<Round> {
        let mut round = Round {
            copied: 0,
            faulted: false,
        };
        if from >= buf.size() {
            return Ok(round);
        }
        let max_size = self.ops.max_size();
        if offset >= max_size {
            return Err(Errno::EFBIG);
        }
        let len = (max_size - offset).min((buf.size() - from) as u64) as usize;
        if offset > self.size() {
            self.zero_tail(self.size());
        }
        for chunk in chunks(offset, len) {
            let n = match self.write_chunk(&chunk, buf, from + chunk.done) {
                Ok(n) => n,
                Err(e) if round.copied == 0 => return Err(e),
                Err(_) => break,
            };
            round.copied += n;
            if n > 0 {
                self.grow_to(offset + round.copied as u64);
            }
            if n < chunk.len {
                round.faulted = true;
                break;
            }
        }
        if round.copied > 0 {
            self.touch_modified();
        }
        Ok(round)
    }

    /// Returns the bytes taken from `src`, short when it faulted.
    fn write_chunk<B: UserSource + ?Sized>(
        &self,
        chunk: &Chunk,
        src: &B,
        from: usize,
    ) -> Result<usize> {
        let page_start = chunk.index * PAGE_SIZE as u64;
        let had_old = page_start < self.size() && !self.is_memory_backed();
        // Old contents matter only if the write leaves some of them.
        let keeps_old = (chunk.start != 0 || chunk.len != PAGE_SIZE) && page_start < self.size();
        let (page, fresh) = match self.cached(chunk.index) {
            Some(_) => (self.page_locked(chunk.index, false)?, false),
            None => (self.load_page(chunk.index, keeps_old)?, true),
        };
        // A new page joins the mapping only once it is reserved and filled, so
        // a failure leaves nothing standing in for the file's contents.
        self.ops.prepare_write(self, chunk.index)?;
        let copy = |data: &mut PageData| src.copy_in(from, &mut data[chunk.start..][..chunk.len]);
        let mut n = page.write(copy);
        if fresh && !keeps_old && had_old && n < chunk.len {
            // The whole page was to be replaced and was not: the rest of it
            // has to be the old contents after all.
            page.write(|data| self.ops.read_page(self, chunk.index, data))?;
            n = page.write(copy);
        }
        if n > 0 {
            if fresh {
                self.insert_page(chunk.index, &page);
            }
            self.dirty_page(&page);
        }
        Ok(n)
    }

    fn grow_to(&self, end: u64) {
        self.update_attr(|attr| attr.size = attr.size.max(end));
    }

    pub(crate) fn touch_modified(&self) {
        let now = self.cache.now();
        self.update_attr(|attr| {
            attr.mtime = now;
            attr.ctime = now;
        });
    }

    /// Zero the part of the cached page holding offset `size` that lies past
    /// it, so that growing the file shows zeros there.
    fn zero_tail(&self, size: u64) {
        let start = (size % PAGE_SIZE as u64) as usize;
        if start == 0 {
            return;
        }
        if let Some(page) = self.cached(size / PAGE_SIZE as u64) {
            page.write(|data| data[start..].fill(0));
        }
    }

    /// Set the file size. Shrinking drops the pages past the end and zeroes
    /// the tail of the last one.
    ///
    /// # Errors
    /// `EISDIR`, `EINVAL`, `EFBIG`, or the file system's error.
    pub fn truncate(&self, size: u64) -> Result<()> {
        self.require_data()?;
        if size > self.ops.max_size() {
            return Err(Errno::EFBIG);
        }
        let _io = self.io.lock();
        let old = self.size();
        self.update_attr(|attr| attr.size = size);
        // The cache is cut only once the file system has agreed: until then
        // its pages may be the only copy of the data.
        if let Err(e) = self.ops.truncate(self, size) {
            self.update_attr(|attr| attr.size = old);
            return Err(e);
        }
        self.zero_tail(old.min(size));
        if size < old {
            self.drop_pages_from(size.div_ceil(PAGE_SIZE as u64));
        }
        self.touch_modified();
        Ok(())
    }

    fn drop_pages_from(&self, first: u64) {
        let dropped = self.mapping.pages.lock().split_off(&first);
        self.cache.forget(dropped.values());
    }

    /// Dirty pages last dirtied at `cutoff` or earlier, as runs of
    /// consecutive indices.
    fn dirty_runs(&self, cutoff: u64) -> Vec<(u64, Vec<Arc<Page>>)> {
        let mut runs: Vec<(u64, Vec<Arc<Page>>)> = Vec::new();
        for (&index, page) in self.mapping.pages.lock().iter() {
            if !page.is_dirty() || page.dirtied_at() > cutoff {
                continue;
            }
            match runs.last_mut() {
                Some((first, run))
                    if *first + run.len() as u64 == index && run.len() < WRITE_RUN_MAX =>
                {
                    run.push(page.clone());
                }
                _ => runs.push((index, alloc::vec![page.clone()])),
            }
        }
        runs
    }

    fn write_run(&self, first: u64, pages: &[Arc<Page>]) -> Result<()> {
        // Cleaned first: a change made while the device writes stays dirty.
        pages.iter().for_each(|page| page.set_clean());
        let written = self.ops.write_pages(self, first, pages);
        if written.is_err() {
            let now = self.cache.now();
            pages.iter().for_each(|page| page.set_dirty(now));
        }
        written
    }

    fn writeback_locked(&self, cutoff: u64) -> Result<()> {
        for (first, pages) in self.dirty_runs(cutoff) {
            self.write_run(first, &pages)?;
        }
        self.flush_meta()?;
        if !self.has_dirty_pages() && self.dirt().is_none() {
            self.cache.remove_dirty(self);
        }
        Ok(())
    }

    fn flush_meta(&self) -> Result<()> {
        let taken = self.meta.swap(0, Ordering::AcqRel);
        let flushed = self.ops.flush_inode(self);
        if flushed.is_err() {
            self.meta.fetch_max(taken, Ordering::AcqRel);
        }
        flushed
    }

    /// Write back pages dirtied at `cutoff` or earlier; a failure is also
    /// counted for `fsync`.
    pub(crate) fn writeback(&self, cutoff: u64) -> Result<()> {
        let _io = self.io.lock();
        let written = self.writeback_locked(cutoff);
        if let Err(e) = written {
            let mut error = self.mapping.error.lock();
            error.count += 1;
            error.last = Some(e);
        }
        written
    }

    /// How many write-backs have failed: what an opener samples.
    pub(crate) fn error_count(&self) -> u64 {
        self.mapping.error.lock().count
    }

    /// Make the data and attributes durable, and report a failure since the
    /// count `seen`, which moves up to date.
    pub(crate) fn fsync_since(&self, seen: &mut u64) -> Result<()> {
        // A failure is counted, so the count below tells of it.
        let _ = self.writeback(u64::MAX);
        let error = self.mapping.error.lock();
        let before = core::mem::replace(seen, error.count);
        match error.last {
            Some(e) if before != error.count => Err(e),
            _ => Ok(()),
        }
    }

    /// Make the file's data and attributes durable in the file system.
    ///
    /// # Errors
    /// A failure of this write-back or of an earlier one not yet reported
    /// through this method; open files keep their own count.
    pub fn fsync(&self) -> Result<()> {
        let mut seen = self.mapping.error.lock().reported;
        let result = self.fsync_since(&mut seen);
        self.mapping.error.lock().reported = seen;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_split_at_page_boundaries() {
        let parts: Vec<_> = chunks(4090, 4200)
            .map(|c| (c.index, c.start, c.len, c.done))
            .collect();
        assert_eq!(parts, [(0, 4090, 6, 0), (1, 0, 4096, 6), (2, 0, 98, 4102)]);
    }

    #[test]
    fn read_ahead_doubles_while_sequential_and_closes_on_a_jump() {
        let mut ahead = ReadAhead::default();
        let windows: Vec<u64> = (0..6).map(|i| ahead.advance(i * 100, 100)).collect();
        assert_eq!(windows, [4, 8, 16, 32, 32, 32]);
        assert_eq!(ahead.advance(10_000, 100), 0);
        assert_eq!(ahead.advance(10_100, 100), 4);
    }
}
