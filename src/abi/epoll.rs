//! Real `epoll` interest/readiness table (level, `EPOLLET`, `EPOLLONESHOT`).

use alloc::vec::Vec;

use super::errno::Errno;
use super::types::EpollEvent;

/// `epoll_ctl` operation codes.
pub const EPOLL_CTL_ADD: i32 = 1;
pub const EPOLL_CTL_DEL: i32 = 2;
pub const EPOLL_CTL_MOD: i32 = 3;

/// `epoll` event flags.
pub const EPOLLIN: u32 = 0x0000_0001;
pub const EPOLLOUT: u32 = 0x0000_0004;
pub const EPOLLERR: u32 = 0x0000_0008;
pub const EPOLLHUP: u32 = 0x0000_0010;
pub const EPOLLONESHOT: u32 = 1 << 30;
pub const EPOLLET: u32 = 1 << 31;

#[derive(Clone, Copy, Debug)]
struct EpollItem {
    fd: i32,
    events: u32,
    data: u64,
    last_ready: u32,
    disabled: bool,
}

/// Per-instance `epoll` interest table.
#[derive(Default)]
pub struct EpollTable {
    items: Vec<EpollItem>,
}

impl EpollTable {
    /// Construct an empty `epoll` table.
    #[must_use]
    pub const fn new() -> Self {
        Self { items: Vec::new() }
    }

    /// Apply `EPOLL_CTL_ADD`, `EPOLL_CTL_MOD`, or `EPOLL_CTL_DEL`.
    pub fn ctl(&mut self, op: i32, fd: i32, event: Option<EpollEvent>) -> Result<(), Errno> {
        match op {
            EPOLL_CTL_ADD => self.add(fd, event.ok_or(Errno::EINVAL)?),
            EPOLL_CTL_MOD => self.modify(fd, event.ok_or(Errno::EINVAL)?),
            EPOLL_CTL_DEL => self.remove(fd),
            _ => Err(Errno::EINVAL),
        }
    }

    fn add(&mut self, fd: i32, ev: EpollEvent) -> Result<(), Errno> {
        if self.items.iter().any(|i| i.fd == fd) {
            return Err(Errno::EEXIST);
        }
        self.items.push(EpollItem {
            fd,
            events: ev.events,
            data: ev.data,
            last_ready: 0,
            disabled: false,
        });
        Ok(())
    }

    fn modify(&mut self, fd: i32, ev: EpollEvent) -> Result<(), Errno> {
        let item = self
            .items
            .iter_mut()
            .find(|i| i.fd == fd)
            .ok_or(Errno::ENOENT)?;
        item.events = ev.events;
        item.data = ev.data;
        item.disabled = false;
        item.last_ready = 0;
        Ok(())
    }

    fn remove(&mut self, fd: i32) -> Result<(), Errno> {
        let pos = self
            .items
            .iter()
            .position(|i| i.fd == fd)
            .ok_or(Errno::ENOENT)?;
        self.items.swap_remove(pos);
        Ok(())
    }

    /// Poll all registered descriptors using `ready_fn(fd) -> event_mask`.
    pub fn collect_ready(
        &mut self,
        max_events: usize,
        mut ready_fn: impl FnMut(i32) -> u32,
    ) -> Vec<EpollEvent> {
        let mut out = Vec::new();
        for item in &mut self.items {
            if out.len() >= max_events || item.disabled {
                continue;
            }
            let raw = ready_fn(item.fd);
            let mask = raw & (item.events | EPOLLERR | EPOLLHUP);
            let is_edge = item.events & EPOLLET != 0;
            let emit = if is_edge {
                mask & !item.last_ready
            } else {
                mask
            };
            item.last_ready = mask;
            if emit == 0 {
                continue;
            }
            if item.events & EPOLLONESHOT != 0 {
                item.disabled = true;
            }
            out.push(EpollEvent {
                events: emit,
                _pad: 0,
                data: item.data,
            });
        }
        out
    }
}
