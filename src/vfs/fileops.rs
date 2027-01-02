//! [`FileOps`]: what a file that is not plain cached data does, with the
//! answers Linux gives for the operations it lacks.

use crate::vfs::file::Whence;
use crate::vfs::types::{Errno, Result, Stat};
use alloc::sync::Arc;

pub const POLLIN: u32 = 0x1;
pub const POLLOUT: u32 = 0x4;
pub const POLLRDNORM: u32 = 0x40;
pub const POLLWRNORM: u32 = 0x100;
/// What a file that cannot block reports.
pub const DEFAULT_POLL: u32 = POLLIN | POLLOUT | POLLRDNORM | POLLWRNORM;

/// Whoever waits for a file to become ready.
pub trait Waiter: Send + Sync {
    fn wake(&self);
}

/// Handed to [`FileOps::poll`]: a file that is not ready keeps the waiter and
/// wakes it when that changes.
#[derive(Default)]
pub struct PollTable {
    waiter: Option<Arc<dyn Waiter>>,
}

impl PollTable {
    pub fn new(waiter: Arc<dyn Waiter>) -> Self {
        PollTable {
            waiter: Some(waiter),
        }
    }

    /// `None` when the caller only asks and will not sleep.
    pub fn waiter(&self) -> Option<Arc<dyn Waiter>> {
        self.waiter.clone()
    }
}

/// What `mmap` of a file maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mapped {
    /// The pages of the page cache, from [`crate::vfs::inode::Inode::page`].
    Pages,
    /// Memory of a device, from this physical address.
    Physical(u64),
}

/// What a file without a name is, for `stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnonKind {
    Pipe,
    Socket,
    /// An anonymous inode: eventfd, epoll, timerfd.
    Other,
}

impl AnonKind {
    /// `st_mode` as Linux reports it.
    pub(crate) const fn mode(self) -> u32 {
        match self {
            AnonKind::Pipe => 0o010_600,
            AnonKind::Socket => 0o140_777,
            AnonKind::Other => 0o600,
        }
    }
}

/// Behaviour of an open file that is not cached data: pipes, terminals,
/// sockets, devices, generated files, epoll.
pub trait FileOps: Send + Sync {
    /// Read at the file's own position; `nonblock` asks for `EAGAIN` instead
    /// of waiting.
    fn read(&self, _buf: &mut [u8], _nonblock: bool) -> Result<usize> {
        Err(Errno::EINVAL)
    }
    fn write(&self, _buf: &[u8], _nonblock: bool) -> Result<usize> {
        Err(Errno::EINVAL)
    }
    /// `pread`; only a file with positions has it.
    fn read_at(&self, _offset: u64, _buf: &mut [u8]) -> Result<usize> {
        Err(Errno::ESPIPE)
    }
    fn write_at(&self, _offset: u64, _buf: &[u8]) -> Result<usize> {
        Err(Errno::ESPIPE)
    }
    /// Move the position of a file that has one.
    fn seek(&self, _offset: i64, _whence: Whence) -> Result<u64> {
        Err(Errno::ESPIPE)
    }
    /// The `POLL*` events ready now.
    fn poll(&self, _table: &mut PollTable) -> u32 {
        DEFAULT_POLL
    }
    fn ioctl(&self, _command: u32, _argument: u64) -> Result<u64> {
        Err(Errno::ENOTTY)
    }
    fn mmap(&self, _offset: u64, _len: u64) -> Result<Mapped> {
        Err(Errno::ENODEV)
    }
    fn anon_kind(&self) -> AnonKind {
        AnonKind::Other
    }
    /// Adjust what `stat` reports; `base` comes from the inode or, without a
    /// name, from [`FileOps::anon_kind`].
    fn stat(&self, base: Stat) -> Result<Stat> {
        Ok(base)
    }
}
