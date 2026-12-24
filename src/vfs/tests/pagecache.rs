//! Cache behaviour: what is read, kept, evicted and written back, and when.

use super::disk::Disk;
use crate::vfs::cache::DIRTY_EXPIRE_NS;
use crate::vfs::page::PAGE_SIZE;
use crate::vfs::pageio::ReadAhead;
use crate::vfs::types::Errno;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

const PAGE: u64 = PAGE_SIZE as u64;

fn read(inode: &crate::vfs::inode::Inode, offset: u64, len: usize) -> Vec<u8> {
    let mut buf = vec![0xEE; len];
    let n = inode
        .read_at(offset, &mut buf, &mut ReadAhead::default())
        .expect("read");
    buf.truncate(n);
    buf
}

#[test]
fn a_page_is_read_once_and_then_served_from_the_cache() {
    let disk = Disk::new(64, 64);
    let (file, device) = disk.file(1, 2 * PAGE);
    assert_eq!(read(&file, PAGE + 1, 3), [2, 2, 2]);
    assert_eq!(read(&file, PAGE + 1, 3), [2, 2, 2]);
    assert_eq!(device.lock().reads, [1]);
    assert_eq!(read(&file, 2 * PAGE - 1, 10), [2]);
    assert!(read(&file, 2 * PAGE, 10).is_empty());
}

#[test]
fn sequential_reads_fetch_ahead() {
    let disk = Disk::new(64, 64);
    let (file, device) = disk.file(1, 20 * PAGE);
    let mut ahead = ReadAhead::default();
    let mut page = [0u8; PAGE_SIZE];
    file.read_at(0, &mut page, &mut ahead).expect("first");
    assert_eq!(device.lock().reads, [0, 1, 2, 3, 4]);
    file.read_at(PAGE, &mut page, &mut ahead).expect("second");
    assert_eq!(device.lock().reads.len(), 10);
}

#[test]
fn writes_stay_in_the_cache_until_fsync_writes_runs() {
    let disk = Disk::new(64, 64);
    let (file, device) = disk.file(1, 4 * PAGE);
    assert_eq!(file.write_at(PAGE - 2, &[9; 4]), Ok(4));
    assert_eq!(file.write_at(3 * PAGE, &[7; 8]), Ok(8));
    assert!(device.lock().writes.is_empty());
    assert_eq!(disk.cache.dirty_pages(), 3);
    assert_eq!(file.fsync(), Ok(()));
    let device = device.lock();
    assert_eq!(device.writes, [(0, 2), (3, 1)]);
    assert_eq!(device.blocks[&0][PAGE_SIZE - 3..], [1, 9, 9]);
    assert_eq!(device.blocks[&1][..3], [9, 9, 2]);
    assert_eq!((disk.cache.dirty_pages(), device.flushed), (0, 1));
}

#[test]
fn a_whole_page_write_does_not_read_the_old_page() {
    let disk = Disk::new(64, 64);
    let (file, device) = disk.file(1, 2 * PAGE);
    file.write_at(0, &[5; PAGE_SIZE]).expect("write");
    assert!(device.lock().reads.is_empty());
}

#[test]
fn eviction_keeps_dirty_and_pinned_pages() {
    let disk = Disk::new(8, 64);
    let (file, _device) = disk.file(1, 32 * PAGE);
    let pinned = file.page(0).expect("pin");
    file.write_at(PAGE, &[1]).expect("dirty one page");
    for index in 2..32 {
        read(&file, index * PAGE, 1);
    }
    assert!(disk.cache.resident_pages() <= 8);
    assert_eq!(disk.cache.dirty_pages(), 1);
    assert!(alloc::sync::Arc::ptr_eq(
        &pinned,
        &file.page(0).expect("same")
    ));
    assert_eq!(read(&file, PAGE, 1), [1]);
}

#[test]
fn too_many_dirty_pages_are_written_back() {
    let disk = Disk::new(100, 200);
    let (file, device) = disk.file(1, 0);
    for index in 0..200 {
        file.write_at(index * PAGE, &[3; PAGE_SIZE]).expect("write");
        assert!(disk.cache.dirty_pages() <= 21);
        assert!(disk.cache.resident_pages() <= 100);
    }
    assert!(device.lock().writes.len() > 1);
}

#[test]
fn old_dirty_pages_are_written_back() {
    let disk = Disk::new(64, 64);
    let (file, device) = disk.file(1, 0);
    file.write_at(0, b"old").expect("write");
    disk.clock.0.store(DIRTY_EXPIRE_NS / 2, Ordering::Relaxed);
    file.write_at(PAGE, b"young").expect("write");
    disk.cache.writeback_expired();
    assert!(device.lock().writes.is_empty());
    disk.clock.0.store(DIRTY_EXPIRE_NS, Ordering::Relaxed);
    disk.cache.writeback_expired();
    assert_eq!(device.lock().writes, [(0, 1)]);
    assert_eq!(disk.cache.dirty_pages(), 1);
}

#[test]
fn dirty_data_outlives_the_last_reference() {
    let disk = Disk::new(64, 64);
    let (file, device) = disk.file(1, 0);
    file.write_at(0, b"keep").expect("write");
    drop(file);
    assert_eq!(disk.cache.sync_dev(99), Ok(()));
    assert_eq!(&device.lock().blocks[&0][..4], b"keep");
    assert_eq!(
        (disk.cache.resident_pages(), disk.cache.listed_pages()),
        (0, 0)
    );
}

#[test]
fn a_failed_write_back_keeps_the_data_and_is_reported_once() {
    let disk = Disk::new(64, 64);
    let (file, device) = disk.file(1, 0);
    file.write_at(0, b"data").expect("write");
    device.lock().fail_writes = true;
    disk.clock.0.store(DIRTY_EXPIRE_NS, Ordering::Relaxed);
    disk.cache.writeback_expired();
    assert_eq!(disk.cache.dirty_pages(), 1);
    device.lock().fail_writes = false;
    assert_eq!(file.fsync(), Err(Errno::EIO));
    assert_eq!(file.fsync(), Ok(()));
    assert_eq!(&device.lock().blocks[&0][..4], b"data");
}

#[test]
fn a_full_volume_gives_a_short_count_then_enospc() {
    let disk = Disk::new(64, 64);
    let (file, device) = disk.file(1, 0);
    device.lock().space = Some(2);
    assert_eq!(file.write_at(0, &vec![4; 3 * PAGE_SIZE]), Ok(2 * PAGE_SIZE));
    assert_eq!(file.size(), 2 * PAGE);
    assert_eq!(file.write_at(2 * PAGE, b"x"), Err(Errno::ENOSPC));
    assert_eq!(file.size(), 2 * PAGE);
}

#[test]
fn a_refused_overwrite_does_not_hide_the_old_contents() {
    let disk = Disk::new(64, 64);
    let (file, device) = disk.file(1, 2 * PAGE);
    device.lock().space = Some(1);
    assert_eq!(file.write_at(PAGE, &[9; PAGE_SIZE]), Err(Errno::ENOSPC));
    assert_eq!(read(&file, PAGE, 2), [2, 2]);
}

#[test]
fn a_read_error_is_not_cached() {
    let disk = Disk::new(64, 64);
    let (file, device) = disk.file(1, PAGE);
    device.lock().fail_reads = true;
    let mut buf = [0u8; 4];
    let err = file.read_at(0, &mut buf, &mut ReadAhead::default());
    assert_eq!(err, Err(Errno::EIO));
    assert_eq!(file.write_at(1, b"a"), Err(Errno::EIO));
    device.lock().fail_reads = false;
    assert_eq!(read(&file, 0, 4), [1, 1, 1, 1]);
}

#[test]
fn truncate_drops_pages_and_zeroes_the_tail() {
    let disk = Disk::new(64, 64);
    let (file, _device) = disk.file(1, 3 * PAGE);
    read(&file, 0, 3 * PAGE_SIZE);
    file.truncate(10).expect("shrink");
    assert_eq!(disk.cache.resident_pages(), 1);
    file.truncate(2 * PAGE).expect("grow");
    let data = read(&file, 0, 3 * PAGE_SIZE);
    assert_eq!(data.len(), 2 * PAGE_SIZE);
    assert_eq!(data[..10], [1; 10]);
    assert!(data[10..].iter().all(|&b| b == 0));
}

#[test]
fn a_write_past_the_end_leaves_zeros_between() {
    let disk = Disk::new(64, 64);
    let (file, _device) = disk.file(1, 3);
    let page = file.page(0).expect("page");
    page.write(|data| data[100] = 0xAA);
    file.write_at(200, b"z").expect("write");
    assert_eq!(read(&file, 100, 1), [0]);
}

#[test]
fn running_out_of_frames_evicts_clean_pages_or_fails() {
    let disk = Disk::new(64, 4);
    let (file, _device) = disk.file(1, 16 * PAGE);
    for index in 0..16 {
        assert_eq!(read(&file, index * PAGE, 1), [index as u8 + 1]);
    }
    let pins: Vec<_> = (0..4).map(|i| file.page(i).expect("pin")).collect();
    assert_eq!(file.page(9).err(), Some(Errno::ENOMEM));
    drop(pins);
    assert!(file.page(9).is_ok());
}
