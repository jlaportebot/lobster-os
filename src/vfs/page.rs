//! Page frames and cached pages. The only module of the file system that may
//! contain `unsafe`: it turns physical frames into byte arrays.

use crate::vfs::wait::SleepLock;
use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// Bytes in one page.
pub const PAGE_SIZE: usize = 4096;
/// The contents of one page.
pub type PageData = [u8; PAGE_SIZE];

/// One frame of memory, freed when dropped.
pub trait PageFrame: Send {
    fn data(&self) -> &PageData;
    fn data_mut(&mut self) -> &mut PageData;
    /// Physical address for mapping into a process, when there is one.
    fn phys_addr(&self) -> Option<u64>;
}

/// Where page frames come from.
pub trait FrameSource: Send + Sync {
    /// A zero-filled frame, or `None` when memory is exhausted.
    fn alloc(&self) -> Option<Box<dyn PageFrame>>;
    /// Memory currently free, used to size the cache.
    fn free_bytes(&self) -> u64;
}

/// Frames taken from the heap, with an optional ceiling so that tests can
/// run out of memory.
pub struct HeapFrames {
    max_frames: usize,
    live: Arc<AtomicUsize>,
}

impl HeapFrames {
    pub fn new(max_frames: usize) -> Self {
        HeapFrames {
            max_frames,
            live: Arc::new(AtomicUsize::new(0)),
        }
    }
}

struct HeapFrame {
    data: Box<PageData>,
    live: Arc<AtomicUsize>,
}

impl PageFrame for HeapFrame {
    fn data(&self) -> &PageData {
        &self.data
    }

    fn data_mut(&mut self) -> &mut PageData {
        &mut self.data
    }

    fn phys_addr(&self) -> Option<u64> {
        None
    }
}

impl Drop for HeapFrame {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::Relaxed);
    }
}

impl FrameSource for HeapFrames {
    fn alloc(&self) -> Option<Box<dyn PageFrame>> {
        if self.live.fetch_add(1, Ordering::Relaxed) >= self.max_frames {
            self.live.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        Some(Box::new(HeapFrame {
            data: Box::new([0; PAGE_SIZE]),
            live: self.live.clone(),
        }))
    }

    fn free_bytes(&self) -> u64 {
        let used = self.live.load(Ordering::Relaxed);
        (self.max_frames.saturating_sub(used) as u64).saturating_mul(PAGE_SIZE as u64)
    }
}

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
pub use kernel::KernelFrames;

#[cfg(all(target_arch = "aarch64", not(feature = "std")))]
mod kernel {
    use super::{Box, FrameSource, PageData, PageFrame, PAGE_SIZE};
    use crate::memory::frame_alloc::{self, Frame};

    /// Frames from the kernel's physical allocator.
    pub struct KernelFrames;

    struct KernelFrame(Frame);

    impl PageFrame for KernelFrame {
        fn data(&self) -> &PageData {
            // SAFETY: the frame is a whole page owned by this value until it
            // is dropped, mapped at `kernel_vaddr` in the direct map, and
            // `[u8; PAGE_SIZE]` has no alignment or validity requirement.
            unsafe { &*(self.0.kernel_vaddr() as *const PageData) }
        }

        fn data_mut(&mut self) -> &mut PageData {
            // SAFETY: as in `data`; `&mut self` makes the access unique
            // among kernel references to this frame.
            unsafe { &mut *(self.0.kernel_vaddr() as *mut PageData) }
        }

        fn phys_addr(&self) -> Option<u64> {
            Some(self.0.paddr.as_u64())
        }
    }

    impl FrameSource for KernelFrames {
        fn alloc(&self) -> Option<Box<dyn PageFrame>> {
            let mut frame = KernelFrame(Frame::new(frame_alloc::allocate_frame()?));
            frame.data_mut().fill(0);
            Some(Box::new(frame))
        }

        fn free_bytes(&self) -> u64 {
            let (total, used, _) = frame_alloc::stats();
            total.saturating_sub(used) as u64 * PAGE_SIZE as u64
        }
    }
}

/// Pages held by one owner: the page cache, or one memory file system.
#[derive(Debug, Default)]
pub struct PageCounts {
    pub resident: AtomicU64,
    pub dirty: AtomicU64,
}

impl PageCounts {
    /// Count one more resident page, unless `max` are there already. One step,
    /// so that writers of different files cannot overshoot together.
    pub(crate) fn reserve(&self, max: u64) -> bool {
        let more = |n| (n < max).then_some(n + 1);
        self.resident
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, more)
            .is_ok()
    }
}

/// A cached page. Whoever holds an `Arc<Page>` pins it: the cache does not
/// evict a page that is referenced outside its mapping.
pub struct Page {
    /// The page lock: held while the device reads into or writes from it.
    frame: SleepLock<Box<dyn PageFrame>>,
    counts: Arc<PageCounts>,
    dirty: AtomicBool,
    dirtied_at: AtomicU64,
    /// Position in the cache's LRU order; 0 while not listed.
    pub(crate) stamp: AtomicU64,
    /// Long-lived holders, which keep the page off the LRU list.
    pub(crate) pins: AtomicU32,
}

impl Page {
    /// Wrap `frame`; the caller has already counted it in `counts.resident`.
    pub(crate) fn new(frame: Box<dyn PageFrame>, counts: Arc<PageCounts>) -> Self {
        Page {
            frame: SleepLock::new(frame),
            counts,
            dirty: AtomicBool::new(false),
            dirtied_at: AtomicU64::new(0),
            stamp: AtomicU64::new(0),
            pins: AtomicU32::new(0),
        }
    }

    /// Run `f` on the contents.
    pub fn read<R>(&self, f: impl FnOnce(&PageData) -> R) -> R {
        f(self.frame.lock().data())
    }

    /// Run `f` on the contents, writable.
    pub fn write<R>(&self, f: impl FnOnce(&mut PageData) -> R) -> R {
        f(self.frame.lock().data_mut())
    }

    pub fn phys_addr(&self) -> Option<u64> {
        self.frame.lock().phys_addr()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    /// When the page last went from clean to dirty.
    pub fn dirtied_at(&self) -> u64 {
        self.dirtied_at.load(Ordering::Relaxed)
    }

    pub(crate) fn set_dirty(&self, now: u64) {
        if !self.dirty.swap(true, Ordering::AcqRel) {
            self.dirtied_at.store(now, Ordering::Relaxed);
            self.counts.dirty.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn set_clean(&self) {
        if self.dirty.swap(false, Ordering::AcqRel) {
            self.counts.dirty.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.set_clean();
        self.counts.resident.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heap_frames_are_zeroed_bounded_and_returned() {
        let frames = HeapFrames::new(1);
        let mut first = frames.alloc().expect("one frame");
        assert!(first.data().iter().all(|&b| b == 0));
        first.data_mut()[0] = 1;
        assert!(frames.alloc().is_none());
        drop(first);
        let again = frames.alloc().expect("frame returned");
        assert_eq!(again.data()[0], 0);
    }

    #[test]
    fn counts_follow_dirty_state_and_lifetime() {
        let counts = Arc::new(PageCounts::default());
        counts.resident.store(1, Ordering::Relaxed);
        let page = Page::new(HeapFrames::new(1).alloc().expect("frame"), counts.clone());
        page.set_dirty(5);
        page.set_dirty(9);
        assert_eq!(
            (page.dirtied_at(), counts.dirty.load(Ordering::Relaxed)),
            (5, 1)
        );
        drop(page);
        assert_eq!(counts.dirty.load(Ordering::Relaxed), 0);
        assert_eq!(counts.resident.load(Ordering::Relaxed), 0);
    }
}
