//! Real futex hash-bucket subsystem (host-testable and `#![no_std]`-clean).

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use super::errno::Errno;
use super::proc::{
    FUTEX_BITSET_MATCH_ANY, FUTEX_CMP_REQUEUE, FUTEX_PRIVATE_FLAG, FUTEX_REQUEUE, FUTEX_WAIT,
    FUTEX_WAIT_BITSET, FUTEX_WAKE, FUTEX_WAKE_BITSET,
};
use crate::sync::spinlock::Spinlock;

const BUCKET_COUNT: usize = 64;

/// Unique key identifying a futex word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FutexKey {
    /// Address-space / TGID for `FUTEX_PRIVATE_FLAG`, or `0` for shared.
    pub space: u64,
    /// User virtual (or physical-aligned) address of the 32-bit futex word.
    pub addr: u64,
}

impl FutexKey {
    /// Construct a futex key; `addr` must be 4-byte aligned.
    pub fn new(tgid: u64, addr: u64, raw_op: u32) -> Result<Self, Errno> {
        if addr & 3 != 0 {
            return Err(Errno::EINVAL);
        }
        let space = if raw_op & FUTEX_PRIVATE_FLAG != 0 {
            tgid
        } else {
            0
        };
        Ok(Self { space, addr })
    }

    fn bucket(self) -> usize {
        let h = self.space.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ self.addr.wrapping_shr(2);
        (h as usize) & (BUCKET_COUNT - 1)
    }
}

/// Single queued waiter on a futex word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FutexWaiter {
    pub tid: u64,
    pub key: FutexKey,
    pub bitset: u32,
}

struct FutexBucket {
    waiters: VecDeque<FutexWaiter>,
}

impl FutexBucket {
    const fn new() -> Self {
        Self {
            waiters: VecDeque::new(),
        }
    }
}

/// Global futex hash table protected by per-bucket spinlocks.
pub struct FutexTable {
    buckets: [Spinlock<FutexBucket>; BUCKET_COUNT],
}

impl FutexTable {
    /// Construct an empty futex table.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buckets: [const { Spinlock::new(FutexBucket::new()) }; BUCKET_COUNT],
        }
    }

    /// Enqueue `tid` on `key` with `bitset` if `current_val == expected`.
    pub fn enqueue_if_eq(
        &self,
        key: FutexKey,
        tid: u64,
        current_val: u32,
        expected: u32,
        bitset: u32,
    ) -> Result<(), Errno> {
        if bitset == 0 {
            return Err(Errno::EINVAL);
        }
        if current_val != expected {
            return Err(Errno::EAGAIN);
        }
        let mut bucket = self.buckets[key.bucket()].lock();
        bucket.waiters.push_back(FutexWaiter { tid, key, bitset });
        Ok(())
    }

    /// Wake up to `max_wake` waiters matching `(key, bitset)`.
    /// Returns the woken thread IDs in FIFO order.
    pub fn wake(&self, key: FutexKey, max_wake: usize, bitset: u32) -> Result<Vec<u64>, Errno> {
        if bitset == 0 {
            return Err(Errno::EINVAL);
        }
        let mut woken = Vec::new();
        let mut remaining = VecDeque::new();
        let mut bucket = self.buckets[key.bucket()].lock();
        while let Some(w) = bucket.waiters.pop_front() {
            let matches = w.key == key && (w.bitset & bitset) != 0;
            if matches && woken.len() < max_wake {
                woken.push(w.tid);
            } else {
                remaining.push_back(w);
            }
        }
        bucket.waiters = remaining;
        Ok(woken)
    }

    /// Wake up to `max_wake` waiters on `src` and requeue up to `max_requeue`
    /// onto `dst`. When `expected` is `Some(val)`, returns `EAGAIN` if
    /// `current_val != val`.
    pub fn requeue(
        &self,
        src: FutexKey,
        dst: FutexKey,
        max_wake: usize,
        max_requeue: usize,
        cmp: Option<(u32, u32)>,
    ) -> Result<(Vec<u64>, usize), Errno> {
        if let Some((current, expected)) = cmp {
            if current != expected {
                return Err(Errno::EAGAIN);
            }
        }
        let woken = self.wake(src, max_wake, FUTEX_BITSET_MATCH_ANY)?;
        let moved = self.move_waiters(src, dst, max_requeue);
        Ok((woken, moved))
    }

    fn move_waiters(&self, src: FutexKey, dst: FutexKey, limit: usize) -> usize {
        if src == dst || limit == 0 {
            return 0;
        }
        let mut to_move = Vec::new();
        {
            let mut src_bucket = self.buckets[src.bucket()].lock();
            let mut kept = VecDeque::new();
            while let Some(mut w) = src_bucket.waiters.pop_front() {
                if w.key == src && to_move.len() < limit {
                    w.key = dst;
                    to_move.push(w);
                } else {
                    kept.push_back(w);
                }
            }
            src_bucket.waiters = kept;
        }
        let count = to_move.len();
        let mut dst_bucket = self.buckets[dst.bucket()].lock();
        for w in to_move {
            dst_bucket.waiters.push_back(w);
        }
        count
    }

    /// Count queued waiters on `key` (useful for diagnostics and tests).
    #[must_use]
    pub fn waiter_count(&self, key: FutexKey) -> usize {
        let bucket = self.buckets[key.bucket()].lock();
        bucket.waiters.iter().filter(|w| w.key == key).count()
    }
}

impl Default for FutexTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Dispatch helper checking valid futex commands.
pub fn is_supported_futex_cmd(cmd: u32) -> bool {
    matches!(
        cmd,
        FUTEX_WAIT
            | FUTEX_WAKE
            | FUTEX_REQUEUE
            | FUTEX_CMP_REQUEUE
            | FUTEX_WAIT_BITSET
            | FUTEX_WAKE_BITSET
    )
}
