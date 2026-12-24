//! Directory blocks: records of (inode, record length, name length, type,
//! name). A directory's names are indexed in memory on first use.

use super::alloc::Disk;
use super::layout::{le16, le32, put16, put32, RawInode};
use super::map;
use crate::vfs::types::{Errno, FileKind, Result};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

const HEADER: usize = 8;

/// The space a record with a name of `len` bytes needs.
fn record_len(len: usize) -> usize {
    (HEADER + len + 3) & !3
}

pub fn file_type(kind: FileKind) -> u8 {
    match kind {
        FileKind::Regular => 1,
        FileKind::Directory => 2,
        FileKind::CharDevice => 3,
        FileKind::BlockDevice => 4,
        FileKind::Fifo => 5,
        FileKind::Socket => 6,
        FileKind::Symlink => 7,
    }
}

pub fn kind_of(file_type: u8) -> Option<FileKind> {
    Some(match file_type {
        1 => FileKind::Regular,
        2 => FileKind::Directory,
        3 => FileKind::CharDevice,
        4 => FileKind::BlockDevice,
        5 => FileKind::Fifo,
        6 => FileKind::Socket,
        7 => FileKind::Symlink,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct Record<'a> {
    pub pos: usize,
    /// Start of the record before this one in the block.
    pub prev: Option<usize>,
    pub ino: u32,
    pub len: usize,
    pub file_type: u8,
    pub name: &'a [u8],
}

impl Record<'_> {
    /// Bytes at the end of this record that a new one could take.
    fn slack(&self) -> usize {
        match self.ino {
            0 => self.len,
            _ => self.len - record_len(self.name.len()),
        }
    }
}

fn parse(block: &[u8], pos: usize, prev: Option<usize>) -> Result<Record<'_>> {
    if pos + HEADER > block.len() {
        return Err(Errno::EIO);
    }
    let len = usize::from(le16(block, pos + 4));
    let name_len = usize::from(block[pos + 6]);
    let fits = len >= record_len(name_len) && len % 4 == 0 && pos + len <= block.len();
    if !fits {
        return Err(Errno::EIO);
    }
    Ok(Record {
        pos,
        prev,
        ino: le32(block, pos),
        len,
        file_type: block[pos + 7],
        name: &block[pos + HEADER..pos + HEADER + name_len],
    })
}

/// The records of one block; stops after the first malformed one. A tail of
/// zeroes, as the previous driver could leave, ends the block.
pub fn records(block: &[u8]) -> impl Iterator<Item = Result<Record<'_>>> {
    let mut at = Some((0, None));
    core::iter::from_fn(move || {
        let (pos, prev) = at?;
        if pos > 0 && block[pos..].iter().all(|&b| b == 0) {
            return None;
        }
        let record = parse(block, pos, prev);
        at = match &record {
            Ok(r) if pos + r.len < block.len() => Some((pos + r.len, Some(pos))),
            _ => None,
        };
        Some(record)
    })
}

/// A whole record, its name included, as bytes.
pub fn encode(ino: u32, len: usize, name: &[u8], file_type: u8) -> Vec<u8> {
    let mut out = alloc::vec![0; record_len(name.len())];
    put32(&mut out, 0, ino);
    put16(&mut out, 4, len as u16);
    out[6] = name.len() as u8;
    out[7] = file_type;
    out[HEADER..HEADER + name.len()].copy_from_slice(name);
    out
}

#[derive(Default)]
pub struct DirIndex {
    /// The logical block of every name, `.` and `..` left out.
    names: BTreeMap<Vec<u8>, u32>,
    /// The largest free space in each logical block.
    slack: Vec<usize>,
}

/// One directory, with the volume it is on.
pub struct Dir<'a> {
    pub disk: &'a mut Disk,
    pub raw: &'a mut RawInode,
    pub index: &'a mut Option<DirIndex>,
    /// The directory's size; it grows by a block when an entry needs one.
    pub size: u64,
}

/// Where a name is.
#[derive(Debug, Clone, Copy)]
pub struct Found {
    pub block: u32,
    lblock: u32,
    pub pos: usize,
    prev: Option<usize>,
    pub ino: u32,
    pub file_type: u8,
}

fn special(name: &[u8]) -> bool {
    name == b"." || name == b".."
}

impl Dir<'_> {
    fn blocks(&self) -> u32 {
        (self.size / self.disk.block_size() as u64) as u32
    }

    /// The device block of logical block `lblock`, which a directory must have.
    pub fn block_at(&mut self, lblock: u32) -> Result<u32> {
        match map::lookup(self.disk, self.raw, u64::from(lblock))? {
            0 => Err(Errno::EIO),
            block => Ok(block),
        }
    }

    fn scan(&mut self, lblock: u32, index: &mut DirIndex) -> Result<usize> {
        let block = self.block_at(lblock)?;
        let mut slack = 0;
        for record in records(self.disk.store.block(block)?) {
            let record = record?;
            slack = slack.max(record.slack());
            if record.ino != 0 && !special(record.name) {
                index.names.insert(record.name.to_vec(), lblock);
            }
        }
        Ok(slack)
    }

    fn index(&mut self) -> Result<&mut DirIndex> {
        if self.index.is_none() {
            let mut index = DirIndex::default();
            for lblock in 0..self.blocks() {
                let slack = self.scan(lblock, &mut index)?;
                index.slack.push(slack);
            }
            *self.index = Some(index);
        }
        self.index.as_mut().ok_or(Errno::EIO)
    }

    pub fn is_empty(&mut self) -> Result<bool> {
        Ok(self.index()?.names.is_empty())
    }

    fn find_in(&mut self, lblock: u32, name: &[u8]) -> Result<Option<Found>> {
        let block = self.block_at(lblock)?;
        for record in records(self.disk.store.block(block)?) {
            let r = record?;
            if r.ino != 0 && r.name == name {
                let (pos, prev, ino, file_type) = (r.pos, r.prev, r.ino, r.file_type);
                return Ok(Some(Found {
                    block,
                    lblock,
                    pos,
                    prev,
                    ino,
                    file_type,
                }));
            }
        }
        Ok(None)
    }

    /// The entry called `name`; `..` is found too.
    pub fn find(&mut self, name: &[u8]) -> Result<Found> {
        let lblock = match special(name) {
            true => 0,
            false => *self.index()?.names.get(name).ok_or(Errno::ENOENT)?,
        };
        self.find_in(lblock, name)?.ok_or(Errno::ENOENT)
    }

    fn rescan(&mut self, lblock: u32) -> Result<()> {
        let block = self.block_at(lblock)?;
        let mut slack = 0;
        for record in records(self.disk.store.block(block)?) {
            slack = slack.max(record?.slack());
        }
        if let Some(index) = self.index.as_mut() {
            index.slack[lblock as usize] = slack;
        }
        Ok(())
    }

    /// Put a record into a block with room for it, returning the block's
    /// largest free space afterwards. The sector that makes the record
    /// visible is written late; what only it can see is written early.
    fn place(&mut self, lblock: u32, ino: u32, name: &[u8], file_type: u8) -> Result<usize> {
        let need = record_len(name.len());
        let block = self.block_at(lblock)?;
        let (mut hole, mut rest) = (None, 0);
        for record in records(self.disk.store.block(block)?) {
            let r = record?;
            match hole {
                None if r.slack() >= need => hole = Some((r.pos, r.len - r.slack(), r.len)),
                _ => rest = rest.max(r.slack()),
            }
        }
        let (pos, used, len) = hole.ok_or(Errno::EIO)?;
        let record = encode(ino, len - used, name, file_type);
        // The field that links the record in: the record before is shortened,
        // or an empty record gets its inode number.
        let commit = if used > 0 { pos + 4 } else { pos };
        let store = &mut self.disk.store;
        store.split(block, pos + used, &record, commit)?;
        if used > 0 {
            store.later(block, commit, &(used as u16).to_le_bytes())?;
        }
        Ok(rest.max(len - used - need))
    }

    /// Add a block to the directory holding just the new record.
    fn grow(&mut self, ino: u32, name: &[u8], file_type: u8) -> Result<u32> {
        let lblock = self.blocks();
        let size = self.disk.block_size();
        let goal = match lblock {
            0 => 0,
            _ => self.block_at(lblock - 1)? + 1,
        };
        let mut mapper = map::Mapper::new(self.disk, self.raw, goal);
        let (block, _) = mapper.map(u64::from(lblock))?;
        let mut data = alloc::vec![0; size].into_boxed_slice();
        let record = encode(ino, size, name, file_type);
        data[..record.len()].copy_from_slice(&record);
        self.disk.store.replace(block, data)?;
        self.size += size as u64;
        Ok(lblock)
    }

    /// Add `name`, which must not exist. The caller writes the directory's
    /// inode late and commits.
    pub fn insert(&mut self, name: &[u8], ino: u32, file_type: u8) -> Result<()> {
        let need = record_len(name.len());
        let room = self.index()?.slack.iter().position(|&s| s >= need);
        let (lblock, slack) = match room {
            Some(i) => (i as u32, self.place(i as u32, ino, name, file_type)?),
            None => {
                let size = self.disk.block_size();
                (self.grow(ino, name, file_type)?, size - need)
            }
        };
        let index = self.index()?;
        index.names.insert(name.to_vec(), lblock);
        match index.slack.get_mut(lblock as usize) {
            Some(old) => *old = slack,
            None => index.slack.push(slack),
        }
        Ok(())
    }

    /// Drop the entry, early: merge it into the record before it.
    pub fn remove(&mut self, name: &[u8]) -> Result<()> {
        let found = self.find(name)?;
        let store = &mut self.disk.store;
        match found.prev {
            Some(prev) => {
                let block = store.block(found.block)?;
                let total = le16(block, prev + 4) + le16(block, found.pos + 4);
                store.edit(found.block, prev + 4, 2, |out| put16(out, 0, total))?;
            }
            None => store.edit(found.block, found.pos, 4, |out| out.fill(0))?,
        }
        self.index()?.names.remove(name);
        self.rescan(found.lblock)
    }

    /// Point an existing entry at another inode, early.
    pub fn retarget(&mut self, name: &[u8], ino: u32, file_type: u8) -> Result<()> {
        let found = self.find(name)?;
        let store = &mut self.disk.store;
        store.edit(found.block, found.pos, 4, |out| put32(out, 0, ino))?;
        store.edit(found.block, found.pos + 7, 1, |out| out[0] = file_type)
    }
}
