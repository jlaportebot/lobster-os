//! The ordered list of deadlines of one core (ADR 0003 step K2). Pure data
//! structure; the generic timer is armed with [`TimerQueue::next_deadline`].
//!
//! Every item has at most one deadline. Only [`TimerQueue::reserve`]
//! allocates when that many items are respected, so expiry works in an
//! interrupt handler.

use alloc::collections::BinaryHeap;
use core::cmp::Reverse;

/// Deadlines in counter ticks, earliest first; equal ones in arming order.
pub struct TimerQueue<T> {
    heap: BinaryHeap<Reverse<(u64, u64, T)>>,
    armed: u64,
}

impl<T: Copy + Ord> TimerQueue<T> {
    /// A queue with no deadlines.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            heap: BinaryHeap::new(),
            armed: 0,
        }
    }

    /// Make room for `items` deadlines.
    pub fn reserve(&mut self, items: usize) {
        self.heap.reserve(items.saturating_sub(self.heap.len()));
    }

    /// Set the deadline of `item`, replacing an earlier one.
    pub fn arm(&mut self, deadline: u64, item: T) {
        self.cancel(item);
        self.armed += 1;
        self.heap.push(Reverse((deadline, self.armed, item)));
    }

    /// Forget the deadline of `item`, if it has one.
    pub fn cancel(&mut self, item: T) {
        self.heap.retain(|&Reverse((_, _, armed))| armed != item);
    }

    /// The earliest deadline.
    #[must_use]
    pub fn next_deadline(&self) -> Option<u64> {
        self.heap.peek().map(|&Reverse((deadline, _, _))| deadline)
    }

    /// Take one item whose deadline has come.
    pub fn pop_due(&mut self, now: u64) -> Option<T> {
        if self.next_deadline()? > now {
            return None;
        }
        self.heap.pop().map(|Reverse((_, _, item))| item)
    }
}

impl<T: Copy + Ord> Default for TimerQueue<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_expire_in_deadline_order_and_never_early() {
        let mut queue = TimerQueue::new();
        queue.arm(30, 'c');
        queue.arm(10, 'a');
        queue.arm(20, 'b');
        assert_eq!(queue.next_deadline(), Some(10));
        assert_eq!(queue.pop_due(9), None);
        assert_eq!(queue.pop_due(25), Some('a'));
        assert_eq!(queue.pop_due(25), Some('b'));
        assert_eq!(queue.pop_due(25), None);
        assert_eq!(queue.next_deadline(), Some(30));
    }

    #[test]
    fn a_deadline_in_the_past_expires_at_once() {
        let mut queue = TimerQueue::new();
        queue.arm(5, 1);
        assert_eq!(queue.pop_due(1000), Some(1));
        assert_eq!(queue.next_deadline(), None);
    }

    #[test]
    fn arming_again_replaces_the_deadline() {
        let mut queue = TimerQueue::new();
        queue.arm(10, 1);
        queue.arm(50, 1);
        assert_eq!(queue.pop_due(20), None);
        assert_eq!(queue.pop_due(50), Some(1));
        assert_eq!(queue.pop_due(50), None);
    }

    #[test]
    fn a_cancelled_deadline_never_expires() {
        let mut queue = TimerQueue::new();
        queue.arm(10, 1);
        queue.arm(10, 2);
        queue.cancel(1);
        assert_eq!(queue.pop_due(10), Some(2));
        assert_eq!(queue.pop_due(10), None);
    }

    #[test]
    fn equal_deadlines_expire_in_arming_order() {
        let mut queue = TimerQueue::new();
        for item in [7, 3, 5] {
            queue.arm(10, item);
        }
        let order: Vec<i32> = std::iter::from_fn(|| queue.pop_due(10)).collect();
        assert_eq!(order, [7, 3, 5]);
    }
}
