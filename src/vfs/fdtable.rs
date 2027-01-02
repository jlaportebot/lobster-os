//! A process's file descriptors.

use crate::vfs::file::File;
use crate::vfs::types::{Errno, Result};
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Default `RLIMIT_NOFILE`.
pub const DEFAULT_FD_LIMIT: usize = 1024;
/// Largest limit a table accepts (Linux `fs.nr_open`).
pub const MAX_FD_LIMIT: usize = 1 << 20;

#[derive(Clone)]
struct Slot {
    file: Arc<File>,
    cloexec: bool,
}

/// Descriptor numbers to open file descriptions. `Clone` is what `fork`
/// does: the copies share the descriptions.
#[derive(Clone)]
pub struct FdTable {
    slots: Vec<Option<Slot>>,
    /// No slot below this one is free.
    first_free: usize,
    limit: usize,
}

impl Default for FdTable {
    fn default() -> Self {
        Self::new(DEFAULT_FD_LIMIT)
    }
}

impl FdTable {
    pub fn new(limit: usize) -> Self {
        FdTable {
            slots: Vec::new(),
            first_free: 0,
            limit: limit.min(MAX_FD_LIMIT),
        }
    }

    /// The lowest free number that is at least `from`.
    fn lowest_free(&self, from: usize) -> Result<usize> {
        let start = from.max(self.first_free);
        let mut fd = start;
        while self.slots.get(fd).is_some_and(Option::is_some) {
            fd += 1;
        }
        if fd < self.limit {
            Ok(fd)
        } else {
            Err(Errno::EMFILE)
        }
    }

    fn set(&mut self, fd: usize, slot: Slot) -> Result<Option<Slot>> {
        if fd >= self.slots.len() {
            let more = fd + 1 - self.slots.len();
            self.slots.try_reserve(more).map_err(|_| Errno::ENOMEM)?;
            self.slots.resize_with(fd + 1, || None);
        }
        let old = self.slots[fd].replace(slot);
        while self.slots.get(self.first_free).is_some_and(Option::is_some) {
            self.first_free += 1;
        }
        Ok(old)
    }

    fn slot(&self, fd: usize) -> Result<&Slot> {
        self.slots
            .get(fd)
            .and_then(Option::as_ref)
            .ok_or(Errno::EBADF)
    }

    /// Give `file` the lowest free number at or above `from`
    /// (`F_DUPFD`, or `open` with 0).
    pub fn insert_from(&mut self, file: Arc<File>, from: usize, cloexec: bool) -> Result<usize> {
        if from >= self.limit {
            return Err(Errno::EINVAL);
        }
        let fd = self.lowest_free(from)?;
        self.set(fd, Slot { file, cloexec })?;
        Ok(fd)
    }

    pub fn insert(&mut self, file: Arc<File>, cloexec: bool) -> Result<usize> {
        let fd = self.lowest_free(0)?;
        self.set(fd, Slot { file, cloexec })?;
        Ok(fd)
    }

    pub fn get(&self, fd: usize) -> Result<Arc<File>> {
        Ok(self.slot(fd)?.file.clone())
    }

    /// Close `fd`, returning its description so the caller can drop it
    /// without holding the table's lock.
    pub fn close(&mut self, fd: usize) -> Result<Arc<File>> {
        let slot = self.slots.get_mut(fd).and_then(Option::take);
        let slot = slot.ok_or(Errno::EBADF)?;
        self.first_free = self.first_free.min(fd);
        Ok(slot.file)
    }

    pub fn dup(&mut self, fd: usize) -> Result<usize> {
        let file = self.get(fd)?;
        self.insert(file, false)
    }

    /// `dup3`: make `new` refer to `old`'s description. Returns whatever
    /// `new` held before.
    ///
    /// # Errors
    /// `EINVAL` when both are the same, `EBADF` for a bad number.
    pub fn dup3(&mut self, old: usize, new: usize, cloexec: bool) -> Result<Option<Arc<File>>> {
        if old == new {
            return Err(Errno::EINVAL);
        }
        let file = self.get(old)?;
        if new >= self.limit {
            return Err(Errno::EBADF);
        }
        let previous = self.set(new, Slot { file, cloexec })?;
        Ok(previous.map(|slot| slot.file))
    }

    /// `dup2`: as `dup3`, but `old == new` changes nothing.
    pub fn dup2(&mut self, old: usize, new: usize) -> Result<Option<Arc<File>>> {
        if old == new {
            return self.slot(old).map(|_| None);
        }
        self.dup3(old, new, false)
    }

    pub fn cloexec(&self, fd: usize) -> Result<bool> {
        Ok(self.slot(fd)?.cloexec)
    }

    pub fn set_cloexec(&mut self, fd: usize, cloexec: bool) -> Result<()> {
        let slot = self.slots.get_mut(fd).and_then(Option::as_mut);
        slot.ok_or(Errno::EBADF)?.cloexec = cloexec;
        Ok(())
    }

    /// Close every close-on-exec descriptor, as `execve` does.
    pub fn close_on_exec(&mut self) -> Vec<Arc<File>> {
        let marked: Vec<usize> = (0..self.slots.len())
            .filter(|&fd| self.cloexec(fd) == Ok(true))
            .collect();
        marked
            .into_iter()
            .filter_map(|fd| self.close(fd).ok())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::file::FileOps;
    use alloc::boxed::Box;

    struct Nothing;

    impl FileOps for Nothing {}

    #[test]
    fn filling_the_lowest_gap_skips_the_numbers_in_use() {
        let mut table = FdTable::new(64);
        let file = File::anonymous(Box::new(Nothing), 0);
        for _ in 0..10 {
            table.insert(file.clone(), false).expect("insert");
        }
        table.close(0).expect("close");
        assert_eq!(table.insert(file, false), Ok(0));
        assert_eq!(table.first_free, 10);
    }
}
