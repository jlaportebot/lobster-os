//! `read`, `write` and `readdir` with caller memory that faults.

use super::disk::Disk;
use super::fs::Tree;
use crate::vfs::inode::Inode;
use crate::vfs::open::flags::*;
use crate::vfs::page::PAGE_SIZE;
use crate::vfs::pageio::ReadAhead;
use crate::vfs::types::{Errno, Result};
use crate::vfs::userbuf::{UserSink, UserSource};
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Range;
use std::cell::RefCell;

/// Memory in which only pages faulted in can be touched, one per fault, and
/// whose fault handler reads the file in use, as a mapping of it would.
struct Paged {
    data: Vec<u8>,
    ready: RefCell<Vec<bool>>,
    /// First byte that can never be touched.
    bad: usize,
    file: Arc<Inode>,
}

impl Paged {
    fn new(data: Vec<u8>, bad: usize, file: &Arc<Inode>) -> Paged {
        let ready = RefCell::new(alloc::vec![false; data.len().div_ceil(PAGE_SIZE)]);
        Paged {
            data,
            ready,
            bad,
            file: file.clone(),
        }
    }

    fn fault(&self, range: Range<usize>) -> Result<()> {
        if range.is_empty() {
            return Ok(());
        }
        if range.start >= self.bad {
            return Err(Errno::EFAULT);
        }
        let mut byte = [0];
        self.file.read_at(0, &mut byte, &mut ReadAhead::default())?;
        self.ready.borrow_mut()[range.start / PAGE_SIZE] = true;
        Ok(())
    }

    /// How many bytes from `at` can be touched now.
    fn reach(&self, at: usize, len: usize) -> usize {
        let ready = self.ready.borrow();
        (at..at + len)
            .take_while(|&i| i < self.bad && ready[i / PAGE_SIZE])
            .count()
    }
}

impl UserSink for Paged {
    fn size(&self) -> usize {
        self.data.len()
    }
    fn fault_in(&mut self, range: Range<usize>) -> Result<()> {
        self.fault(range)
    }
    fn copy_out(&mut self, at: usize, src: &[u8]) -> usize {
        let n = self.reach(at, src.len());
        self.data[at..at + n].copy_from_slice(&src[..n]);
        n
    }
}

impl UserSource for Paged {
    fn size(&self) -> usize {
        self.data.len()
    }
    fn fault_in(&self, range: Range<usize>) -> Result<()> {
        self.fault(range)
    }
    fn copy_in(&self, at: usize, dst: &mut [u8]) -> usize {
        let n = self.reach(at, dst.len());
        dst[..n].copy_from_slice(&self.data[at..at + n]);
        n
    }
}

const SIZE: usize = 3 * PAGE_SIZE;

#[test]
fn reads_and_writes_resume_after_each_fault() {
    let disk = Disk::new(64, 64);
    let (file, _device) = disk.file(1, SIZE as u64);
    let mut sink = Paged::new(alloc::vec![0; SIZE], SIZE, &file);
    let read = file.read_to(0, &mut sink, &mut ReadAhead::default());
    assert_eq!(read, Ok(SIZE));
    assert_eq!(sink.data[SIZE - 1], 3);
    let source = Paged::new(alloc::vec![9; SIZE], SIZE, &file);
    assert_eq!(file.write_from(Some(100), &source), Ok((100, SIZE)));
    let mut back = alloc::vec![0; SIZE + 100];
    file.read_at(0, &mut back, &mut ReadAhead::default())
        .expect("read");
    assert_eq!((back[99], back[100], back[SIZE + 99]), (1, 9, 9));
}

#[test]
fn a_bad_address_gives_the_short_count_then_efault() {
    let disk = Disk::new(64, 64);
    let (file, _device) = disk.file(1, SIZE as u64);
    let mut sink = Paged::new(alloc::vec![0; SIZE], PAGE_SIZE, &file);
    let read = file.read_to(0, &mut sink, &mut ReadAhead::default());
    assert_eq!(read, Ok(PAGE_SIZE));
    let nothing = Paged::new(alloc::vec![9; SIZE], 0, &file);
    assert_eq!(file.write_from(Some(0), &nothing), Err(Errno::EFAULT));
    assert_eq!(file.size(), SIZE as u64);
}

#[test]
fn a_page_half_replaced_keeps_the_rest_of_its_old_contents() {
    let disk = Disk::new(64, 64);
    let (file, _device) = disk.file(1, 2 * PAGE_SIZE as u64);
    let (other, _) = disk.file(2, 1);
    let source = Paged::new(alloc::vec![9; PAGE_SIZE], 10, &other);
    assert_eq!(
        file.write_from(Some(PAGE_SIZE as u64), &source),
        Ok((4096, 10))
    );
    let mut page = [0; PAGE_SIZE];
    file.read_at(4096, &mut page, &mut ReadAhead::default())
        .expect("read");
    assert_eq!((page[9], page[10], page[4095]), (9, 2, 2));
}

#[test]
fn readdir_holds_no_lock_while_it_hands_out_entries() {
    let t = Tree::new();
    t.mkdir("/d");
    for i in 0..80 {
        t.put(&format!("/d/{i}"), b"");
    }
    let dir = t.open("/d", O_RDONLY).expect("open");
    let mut names = Vec::new();
    dir.readdir(|entry| {
        // Needs the directory's lock.
        t.put("/d/0", b"x");
        names.push(entry.name.to_vec());
        names.len() != 50
    })
    .expect("first");
    names.pop();
    dir.readdir(|entry| {
        names.push(entry.name.to_vec());
        true
    })
    .expect("rest");
    assert_eq!(names.len(), 82);
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 82);
}
