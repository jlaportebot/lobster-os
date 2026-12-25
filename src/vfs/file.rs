//! [`File`], an open file description: what `open` returns and what `dup`ed
//! descriptors share, with its offset and status flags.

use crate::vfs::attr::without_setid;
use crate::vfs::fileops::{AnonKind, Mapped, PollTable, DEFAULT_POLL};
use crate::vfs::inode::{next_dev, DirEntry, Inode, FIRST_COOKIE};
use crate::vfs::mount::Location;
use crate::vfs::open::flags::*;
use crate::vfs::page::PAGE_SIZE;
use crate::vfs::pageio::ReadAhead;
use crate::vfs::path::Ctx;
use crate::vfs::types::{Errno, FileKind, Result, Stat, MAX_FILE_SIZE};
use crate::vfs::userbuf::{UserSink, UserSource};
use crate::vfs::wait::SleepLock;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Status flags `fcntl(F_SETFL)` may change.
const SETTABLE_FLAGS: u32 = O_APPEND | O_NONBLOCK;
/// Cookie of the `.` entry.
const DOT_COOKIE: u64 = 1;

pub use crate::vfs::fileops::FileOps;

/// Where `lseek` counts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whence {
    Set,
    Current,
    End,
    Data,
    Hole,
}

#[derive(Default)]
struct Cursor {
    /// Byte offset, or the cookie of the last directory entry returned.
    offset: u64,
    ahead: ReadAhead,
}

/// An open file description.
pub struct File {
    /// Where it was opened; `None` for pipes and sockets.
    location: Option<Location>,
    ops: Option<Box<dyn FileOps>>,
    flags: AtomicU32,
    /// The opener may write without clearing the set-id bits.
    keeps_setid: bool,
    cursor: SleepLock<Cursor>,
    /// Owner and creation time of a file without a name.
    born: (u32, u32, u64),
    /// Number of a file without a name.
    anon_ino: u64,
    /// Failed write-backs of the inode this file has heard of.
    errors_seen: AtomicU64,
}

impl File {
    fn build(
        location: Option<Location>,
        ops: Option<Box<dyn FileOps>>,
        flags: u32,
        keeps_setid: bool,
        born: (u32, u32, u64),
    ) -> Arc<File> {
        static NEXT_INO: AtomicU64 = AtomicU64::new(1);
        let inode = location.as_ref().and_then(|l| l.dentry.inode());
        let errors_seen = AtomicU64::new(inode.map_or(0, |i| i.error_count()));
        Arc::new(File {
            errors_seen,
            born,
            anon_ino: NEXT_INO.fetch_add(1, Ordering::Relaxed),
            location,
            ops,
            flags: AtomicU32::new(flags & !(O_CREAT | O_EXCL | O_NOCTTY | O_TRUNC | O_CLOEXEC)),
            keeps_setid,
            cursor: SleepLock::new(Cursor::default()),
        })
    }

    /// An open file on a location that passed the `open` checks.
    pub(crate) fn open(ctx: &Ctx, at: Location, flags: u32) -> Result<Arc<File>> {
        let inode = at.inode()?;
        let ops = inode.ops.open(inode)?;
        Ok(Self::build(
            Some(at),
            ops,
            flags,
            ctx.cred.fsetid,
            (0, 0, 0),
        ))
    }

    /// A file with no name in the tree, owned by root.
    pub fn anonymous(ops: Box<dyn FileOps>, flags: u32) -> Arc<File> {
        Self::anonymous_for(ops, flags, (0, 0, 0))
    }

    /// A file with no name, such as a pipe end, made by user `uid` of group
    /// `gid` at time `now`.
    pub fn anonymous_for(
        ops: Box<dyn FileOps>,
        flags: u32,
        (uid, gid, now): (u32, u32, u64),
    ) -> Arc<File> {
        Self::build(None, Some(ops), flags, true, (uid, gid, now))
    }

    pub fn location(&self) -> Option<&Location> {
        self.location.as_ref()
    }

    fn inode(&self) -> Option<&Arc<Inode>> {
        self.location.as_ref()?.dentry.inode()
    }

    /// Access mode and status flags, as `F_GETFL` reports them.
    pub fn flags(&self) -> u32 {
        self.flags.load(Ordering::Relaxed)
    }

    /// Change the status flags, as `F_SETFL` does.
    pub fn set_status_flags(&self, flags: u32) {
        let keep = self.flags() & !SETTABLE_FLAGS;
        self.flags
            .store(keep | (flags & SETTABLE_FLAGS), Ordering::Relaxed);
    }

    fn require_readable(&self) -> Result<()> {
        match self.flags() & O_ACCMODE {
            O_WRONLY => Err(Errno::EBADF),
            _ => Ok(()),
        }
    }

    fn require_writable(&self) -> Result<()> {
        match self.flags() & O_ACCMODE {
            O_RDONLY => Err(Errno::EBADF),
            _ => Ok(()),
        }
    }

    fn nonblock(&self) -> bool {
        self.flags() & O_NONBLOCK != 0
    }

    /// The inode whose cached data this file reads and writes.
    fn data(&self) -> Result<&Arc<Inode>> {
        let inode = self.inode().ok_or(Errno::EINVAL)?;
        match inode.kind() {
            FileKind::Regular => Ok(inode),
            FileKind::Directory => Err(Errno::EISDIR),
            // A device node that nothing is registered for.
            _ => Err(Errno::ENXIO),
        }
    }

    pub fn read(&self, buf: &mut [u8]) -> Result<usize> {
        if let Some(ops) = &self.ops {
            self.require_readable()?;
            return ops.read(buf, self.nonblock());
        }
        self.read_to(buf)
    }

    pub fn write(&self, buf: &[u8]) -> Result<usize> {
        if let Some(ops) = &self.ops {
            self.require_writable()?;
            return ops.write(buf, self.nonblock());
        }
        self.write_from(buf)
    }

    /// `read` of cached data into memory that may fault.
    ///
    /// # Errors
    /// As [`File::read`]; `EINVAL` for a file with operations of its own.
    pub fn read_to<B: UserSink + ?Sized>(&self, buf: &mut B) -> Result<usize> {
        self.require_readable()?;
        if self.ops.is_some() {
            return Err(Errno::EINVAL);
        }
        let inode = self.data()?;
        let mut cursor = self.cursor.lock();
        let offset = cursor.offset;
        check_range(offset, buf.size())?;
        let done = inode.read_to(offset, buf, &mut cursor.ahead)?;
        cursor.offset += done as u64;
        Ok(done)
    }

    /// `write` of cached data from memory that may fault.
    ///
    /// # Errors
    /// As [`File::write`]; `EINVAL` for a file with operations of its own.
    pub fn write_from<B: UserSource + ?Sized>(&self, buf: &B) -> Result<usize> {
        self.require_writable()?;
        if self.ops.is_some() {
            return Err(Errno::EINVAL);
        }
        let inode = self.data()?;
        // As on Linux, an empty write does not even move to the end.
        if buf.size() == 0 {
            return Ok(0);
        }
        let mut cursor = self.cursor.lock();
        check_range(cursor.offset, buf.size())?;
        let at = (self.flags() & O_APPEND == 0).then_some(cursor.offset);
        let (at, done) = inode.write_from(at, buf)?;
        cursor.offset = at + done as u64;
        self.wrote(inode, done)?;
        Ok(done)
    }

    /// Read at `offset` without moving the file offset.
    pub fn pread(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        self.require_readable()?;
        if let Some(ops) = &self.ops {
            return ops.read_at(offset, buf);
        }
        check_range(offset, buf.len())?;
        self.data()?.read_at(offset, buf, &mut ReadAhead::default())
    }

    /// Write at `offset` without moving the file offset. With `O_APPEND` the
    /// data goes to the end, as on Linux.
    pub fn pwrite(&self, offset: u64, buf: &[u8]) -> Result<usize> {
        self.require_writable()?;
        if let Some(ops) = &self.ops {
            return ops.write_at(offset, buf);
        }
        let inode = self.data()?;
        check_range(offset, buf.len())?;
        let done = if self.flags() & O_APPEND != 0 {
            inode.append(buf)?.1
        } else {
            inode.write_at(offset, buf)?
        };
        self.wrote(inode, done)?;
        Ok(done)
    }

    fn wrote(&self, inode: &Inode, done: usize) -> Result<()> {
        if done > 0 && !self.keeps_setid {
            inode.update_attr(|attr| attr.mode = without_setid(attr.mode));
        }
        // `O_SYNC` contains the `O_DSYNC` bit: both write through.
        if done > 0 && self.flags() & O_DSYNC != 0 {
            self.fsync()?;
        }
        Ok(())
    }

    pub fn seek(&self, offset: i64, whence: Whence) -> Result<u64> {
        if let Some(ops) = &self.ops {
            return ops.seek(offset, whence);
        }
        let inode = self.inode().ok_or(Errno::ESPIPE)?;
        let kind = inode.kind();
        if matches!(kind, FileKind::Fifo | FileKind::Socket) {
            return Err(Errno::ESPIPE);
        }
        let mut cursor = self.cursor.lock();
        let base = match whence {
            Whence::Set => 0,
            Whence::Current => cursor.offset,
            Whence::End if kind != FileKind::Directory => inode.size(),
            Whence::End => return Err(Errno::EINVAL),
            Whence::Data | Whence::Hole => {
                cursor.offset = data_or_hole(inode, offset, whence)?;
                return Ok(cursor.offset);
            }
        };
        let target = i64::try_from(base)
            .ok()
            .and_then(|base| base.checked_add(offset))
            .filter(|&target| target >= 0)
            .ok_or(Errno::EINVAL)?;
        cursor.offset = target as u64;
        Ok(cursor.offset)
    }

    pub fn stat(&self) -> Result<Stat> {
        let named = self.inode().map(|i| i.stat());
        match &self.ops {
            Some(ops) => ops.stat(named.unwrap_or_else(|| self.anon_stat(ops.anon_kind()))),
            None => named.ok_or(Errno::EINVAL),
        }
    }

    fn anon_stat(&self, kind: AnonKind) -> Stat {
        static DEV: AtomicU64 = AtomicU64::new(0);
        if DEV.load(Ordering::Relaxed) == 0 {
            // A lost race only skips a device number.
            let _ = DEV.compare_exchange(0, next_dev(), Ordering::Relaxed, Ordering::Relaxed);
        }
        let (uid, gid, time) = self.born;
        Stat {
            dev: DEV.load(Ordering::Relaxed),
            ino: self.anon_ino,
            mode: kind.mode(),
            nlink: 1,
            uid,
            gid,
            rdev: 0,
            size: 0,
            blksize: PAGE_SIZE as u32,
            blocks: 0,
            atime: time,
            mtime: time,
            ctime: time,
        }
    }

    /// The events ready now; cached files are always ready.
    pub fn poll(&self, table: &mut PollTable) -> u32 {
        self.ops
            .as_ref()
            .map_or(DEFAULT_POLL, |ops| ops.poll(table))
    }

    pub fn ioctl(&self, command: u32, argument: u64) -> Result<u64> {
        match &self.ops {
            Some(ops) => ops.ioctl(command, argument),
            None => Err(Errno::ENOTTY),
        }
    }

    /// What mapping `len` bytes from `offset` maps.
    ///
    /// # Errors
    /// `EACCES` for a file not open for reading, `ENODEV` where there is
    /// nothing to map.
    pub fn mmap(&self, offset: u64, len: u64) -> Result<Mapped> {
        self.require_readable().map_err(|_| Errno::EACCES)?;
        match &self.ops {
            Some(ops) => ops.mmap(offset, len),
            None => self
                .data()
                .map(|_| Mapped::Pages)
                .map_err(|_| Errno::ENODEV),
        }
    }

    pub fn truncate(&self, size: u64) -> Result<()> {
        if self.require_writable().is_err() {
            return Err(Errno::EINVAL);
        }
        let inode = self.data().map_err(|_| Errno::EINVAL)?;
        inode.truncate(size)?;
        self.wrote(inode, 1)
    }

    /// The truncation of `O_TRUNC`, which a read-only open also performs.
    pub(crate) fn truncate_on_open(&self) -> Result<()> {
        let inode = self.data()?;
        inode.truncate(0)?;
        self.wrote(inode, 1)
    }

    pub fn fsync(&self) -> Result<()> {
        let inode = self.inode().ok_or(Errno::EINVAL)?;
        let mut seen = self.errors_seen.load(Ordering::Relaxed);
        let result = inode.fsync_since(&mut seen);
        self.errors_seen.store(seen, Ordering::Relaxed);
        result
    }

    /// Report entries from the current position until `emit` returns false;
    /// that entry is reported again next time. No lock is held while `emit`
    /// runs: it may write to the caller's memory, which may fault.
    pub fn readdir(&self, mut emit: impl FnMut(DirEntry<'_>) -> bool) -> Result<()> {
        let location = self.location.as_ref().ok_or(Errno::ENOTDIR)?;
        if !location.inode()?.is_dir() {
            return Err(Errno::ENOTDIR);
        }
        let mut emitted = false;
        loop {
            let (mut last, batch) = match self.next_entries(location) {
                Ok(found) => found,
                Err(_) if emitted => return Ok(()),
                Err(e) => return Err(e),
            };
            for entry in &batch {
                if !emit(entry.borrowed()) {
                    self.cursor.lock().offset = last;
                    return Ok(());
                }
                last = entry.cookie;
                emitted = true;
            }
            if batch.len() < READDIR_BATCH {
                return Ok(());
            }
        }
    }

    /// The next entries and the cookie they follow; moves past them.
    fn next_entries(&self, location: &Location) -> Result<(u64, Vec<OwnedEntry>)> {
        let inode = location.inode()?;
        let mut cursor = self.cursor.lock();
        let _io = inode.io.lock();
        if inode.attr().nlink == 0 {
            return Err(Errno::ENOENT);
        }
        let from = cursor.offset;
        let mut batch = Vec::new();
        list(location, from, &mut |entry: DirEntry<'_>| {
            let room = batch.len() < READDIR_BATCH;
            if room {
                batch.push(OwnedEntry::from(entry));
            }
            room
        })?;
        cursor.offset = batch.last().map_or(from, |e| e.cookie);
        Ok((from, batch))
    }
}

/// Entries `readdir` collects before it lets its locks go.
const READDIR_BATCH: usize = 32;

/// A [`DirEntry`] that outlives the directory's locks.
struct OwnedEntry {
    name: Vec<u8>,
    ino: u64,
    kind: FileKind,
    cookie: u64,
}

impl OwnedEntry {
    fn from(entry: DirEntry<'_>) -> Self {
        OwnedEntry {
            name: entry.name.to_vec(),
            ino: entry.ino,
            kind: entry.kind,
            cookie: entry.cookie,
        }
    }

    fn borrowed(&self) -> DirEntry<'_> {
        DirEntry {
            name: &self.name,
            ino: self.ino,
            kind: self.kind,
            cookie: self.cookie,
        }
    }
}

/// An access may not end past the largest offset, as Linux checks.
fn check_range(offset: u64, len: usize) -> Result<()> {
    match offset.checked_add(len as u64) {
        Some(end) if end <= MAX_FILE_SIZE => Ok(()),
        _ => Err(Errno::EINVAL),
    }
}

/// `SEEK_DATA` and `SEEK_HOLE`: a memory file has data where it has pages;
/// elsewhere the whole file counts as data, which Linux allows.
fn data_or_hole(inode: &Inode, offset: i64, whence: Whence) -> Result<u64> {
    let size = inode.size();
    let offset = u64::try_from(offset).map_err(|_| Errno::ENXIO)?;
    if offset >= size {
        return Err(Errno::ENXIO);
    }
    let data = whence == Whence::Data;
    if !inode.is_memory_backed() {
        return Ok(if data { offset } else { size });
    }
    let found = inode.next_page_boundary(offset, data);
    match found {
        Some(at) if at < size => Ok(at),
        _ if data => Err(Errno::ENXIO),
        _ => Ok(size),
    }
}

/// `.`, `..` and then the file system's entries after `from`.
fn list(at: &Location, from: u64, emit: &mut dyn FnMut(DirEntry<'_>) -> bool) -> Result<()> {
    let inode = at.inode()?;
    let parent = at.dentry.parent();
    let above = parent.as_ref().and_then(|p| p.inode()).unwrap_or(inode);
    let dots: [(&[u8], u64, u64); 2] = [
        (b".", inode.ino(), DOT_COOKIE),
        (b"..", above.ino(), FIRST_COOKIE),
    ];
    for (name, ino, cookie) in dots {
        let entry = DirEntry {
            name,
            ino,
            kind: FileKind::Directory,
            cookie,
        };
        if from < cookie && !emit(entry) {
            return Ok(());
        }
    }
    inode.ops.readdir(inode, from.max(FIRST_COOKIE), emit)
}
