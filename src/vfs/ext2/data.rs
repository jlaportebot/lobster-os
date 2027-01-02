//! File contents: reading and writing pages, truncation, and the release of an
//! inode's storage.

use super::layout::*;
use super::map::{self, Mapper};
use super::volume::{Node, Stage, Volume};
use crate::vfs::inode::Inode;
use crate::vfs::page::{Page, PageData, PAGE_SIZE};
use crate::vfs::types::{Errno, FileKind, Result};
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Blocks one more block of a file may cost: itself and three tables.
const BLOCK_WORST_CASE: u64 = 4;
const XATTR_MAGIC: u32 = 0xEA02_0000;

/// Contiguous device blocks and the bytes to put there.
#[derive(Default)]
struct Runs(Vec<(u32, Vec<u8>)>);

impl Runs {
    fn push(&mut self, block: u32, data: &[u8]) {
        match self.0.last_mut() {
            Some((first, run)) if *first + (run.len() / data.len()) as u32 == block => {
                run.extend_from_slice(data);
            }
            _ => self.0.push((block, data.to_vec())),
        }
    }
}

/// Whether the block pointers of a record are pointers, not inline data.
pub(super) fn has_block_map(raw: &RawInode, block_size: usize) -> Result<bool> {
    let acl = match raw.acl_block() {
        0 => 0,
        _ => (block_size / 512) as u32,
    };
    Ok(match raw.kind()? {
        FileKind::Regular | FileKind::Directory => true,
        FileKind::Symlink => raw.sectors() > acl,
        _ => false,
    })
}

impl Volume {
    pub(super) fn split(&mut self, ino: u32) -> Result<(&mut super::alloc::Disk, &mut Node)> {
        self.node(ino)?;
        let node = self.nodes.get_mut(&ino).ok_or(Errno::EIO)?;
        Ok((&mut self.disk, node))
    }

    pub fn read_page(&mut self, ino: u32, index: u64, data: &mut PageData) -> Result<()> {
        let size = self.disk.block_size();
        let per_page = (PAGE_SIZE / size) as u64;
        let (disk, node) = self.split(ino)?;
        for (i, out) in data.chunks_mut(size).enumerate() {
            let block = map::lookup(disk, &node.raw, index * per_page + i as u64)?;
            if block != 0 {
                disk.store.read_data(block, out)?;
            }
        }
        Ok(())
    }

    pub fn read_link(&mut self, ino: u32, len: usize) -> Result<Vec<u8>> {
        let size = self.disk.block_size();
        let (disk, node) = self.split(ino)?;
        if !has_block_map(&node.raw, size)? {
            let inline = node.raw.inline_data();
            return Ok(inline.get(..len).ok_or(Errno::EIO)?.to_vec());
        }
        let mut data = alloc::vec![0; size];
        disk.store.read_data(node.raw.block(0), &mut data)?;
        data.truncate(len);
        Ok(data)
    }

    /// Set aside the blocks that writing page `index` back will need.
    pub fn reserve(&mut self, ino: u32, index: u64) -> Result<()> {
        let size = self.disk.block_size();
        let per_page = (PAGE_SIZE / size) as u64;
        let (disk, node) = self.split(ino)?;
        if node.reserved_pages.contains_key(&index) {
            return Ok(());
        }
        let (mut data, mut tables) = (0, Vec::new());
        for lblock in index * per_page..(index + 1) * per_page {
            let path = map::path(lblock, size)?;
            let mut block = node.raw.block(path.slot);
            for level in 0..path.depth {
                if block == 0 {
                    let mut prefix = [0; 2];
                    prefix[..level].copy_from_slice(&path.index[..level]);
                    let table = (path.slot, level, prefix);
                    if !node.reserved_tables.contains(&table) && !tables.contains(&table) {
                        tables.push(table);
                    }
                } else {
                    block = disk.store.peek32(block, path.index[level] * 4)?;
                }
            }
            data += u64::from(block == 0);
        }
        let need = data + tables.len() as u64;
        disk.require_space(need)?;
        disk.reserved += need;
        node.reserved_pages.insert(index, data);
        node.reserved_tables.extend(tables);
        Ok(())
    }

    /// Give back the reservation of the pages `wanted` picks.
    fn release(&mut self, ino: u32, wanted: impl Fn(u64) -> bool) -> Result<()> {
        let (disk, node) = self.split(ino)?;
        node.reserved_pages.retain(|&page, &mut blocks| {
            let gone = wanted(page);
            disk.reserved -= if gone { blocks } else { 0 };
            !gone
        });
        if node.reserved_pages.is_empty() {
            disk.reserved -= node.reserved_tables.len() as u64;
            node.reserved_tables.clear();
        }
        Ok(())
    }

    /// Allocate what is missing under the pages and gather their bytes.
    fn map_pages(&mut self, inode: &Inode, first: u64, pages: &[Arc<Page>]) -> Result<Runs> {
        let size = self.disk.block_size();
        let per_page = PAGE_SIZE / size;
        let end = inode.size().div_ceil(size as u64);
        let ino = inode.ino() as u32;
        let group = (ino - 1) / self.disk.sb.inodes_per_group();
        let mut goal = self.disk.block_of_bit(group as usize, 0);
        let (disk, node) = self.split(ino)?;
        let start = first * per_page as u64;
        if start > 0 {
            match map::lookup(disk, &node.raw, start - 1)? {
                0 => {}
                before => goal = before + 1,
            }
        }
        let mut runs = Runs::default();
        let mut mapper = Mapper::new(disk, &mut node.raw, goal);
        for (p, page) in pages.iter().enumerate() {
            let bytes = page.read(|data| data.to_vec());
            for (i, chunk) in bytes.chunks(size).enumerate() {
                let lblock = start + (p * per_page + i) as u64;
                if lblock >= end {
                    break;
                }
                runs.push(mapper.map(lblock)?.0, chunk);
            }
        }
        Ok(runs)
    }

    /// `ENOSPC` before anything is changed if the pages that have no
    /// reservation (dirtied through a mapping) may not fit.
    fn check_unreserved(&mut self, ino: u32, first: u64, count: usize) -> Result<()> {
        let per_page = (PAGE_SIZE / self.disk.block_size()) as u64;
        let node = self.node(ino)?;
        let unreserved = (first..first + count as u64)
            .filter(|page| !node.reserved_pages.contains_key(page))
            .count() as u64;
        match unreserved {
            0 => Ok(()),
            n => self.disk.require_space(n * per_page + BLOCK_WORST_CASE),
        }
    }

    pub fn write_pages(&mut self, inode: &Inode, first: u64, pages: &[Arc<Page>]) -> Result<()> {
        self.check_unreserved(inode.ino() as u32, first, pages.len())?;
        let runs = self.map_pages(inode, first, pages)?;
        for (block, data) in &runs.0 {
            self.disk.store.write_data(*block, data)?;
        }
        self.put_inode(inode, Stage::Late)?;
        self.disk.store.commit()?;
        let end = first + pages.len() as u64;
        self.release(inode.ino() as u32, |page| (first..end).contains(&page))
    }

    pub fn truncate(&mut self, inode: &Inode, size: u64) -> Result<()> {
        let block_size = self.disk.block_size() as u64;
        let ino = inode.ino() as u32;
        map::path(size.saturating_sub(1) / block_size, block_size as usize)?;
        self.release(ino, |page| page >= size.div_ceil(PAGE_SIZE as u64))?;
        let (disk, node) = self.split(ino)?;
        let freed = map::unmap_from(disk, &mut node.raw, size.div_ceil(block_size))?;
        self.zero_tail(ino, size)?;
        self.put_inode(inode, Stage::Early)?;
        self.disk.store.commit()?;
        self.free_after_barrier(&freed)
    }

    /// Clear the rest of the block holding the new end of the file.
    fn zero_tail(&mut self, ino: u32, size: u64) -> Result<()> {
        let block_size = self.disk.block_size();
        let used = (size % block_size as u64) as usize;
        if used == 0 {
            return Ok(());
        }
        let (disk, node) = self.split(ino)?;
        let block = map::lookup(disk, &node.raw, size / block_size as u64)?;
        if block == 0 {
            return Ok(());
        }
        let mut data = alloc::vec![0; block_size];
        disk.store.read_data(block, &mut data)?;
        data[used..].fill(0);
        disk.store.write_data(block, &data)
    }

    /// Return blocks whose pointers have been written as gone.
    pub(super) fn free_after_barrier(&mut self, freed: &[u32]) -> Result<()> {
        if freed.is_empty() {
            return Ok(());
        }
        self.disk.store.barrier()?;
        for &block in freed {
            self.disk.free_block(block)?;
        }
        self.disk.store.commit()
    }

    pub fn flush_inode(&mut self, inode: &Inode) -> Result<()> {
        let mut raw = self.node(inode.ino() as u32)?.raw;
        raw.set_attr(&inode.attr());
        if raw != self.node(inode.ino() as u32)?.raw {
            self.begin()?;
            self.put_inode(inode, Stage::Early)?;
            self.disk.store.commit()?;
        }
        self.disk.store.barrier()
    }

    /// The last reference is gone: save the attributes, or free an inode
    /// that no name leads to.
    pub fn evict(&mut self, inode: &Inode) -> Result<()> {
        let ino = inode.ino() as u32;
        if !self.nodes.contains_key(&ino) && inode.attr().nlink > 0 {
            return Ok(());
        }
        let done = match inode.attr().nlink {
            0 => self.delete(inode),
            _ => self.flush_attr(inode),
        };
        self.nodes.remove(&ino);
        done
    }

    fn flush_attr(&mut self, inode: &Inode) -> Result<()> {
        let mut raw = self.node(inode.ino() as u32)?.raw;
        raw.set_attr(&inode.attr());
        if raw == self.node(inode.ino() as u32)?.raw {
            return Ok(());
        }
        self.begin()?;
        self.put_inode(inode, Stage::Early)?;
        self.disk.store.commit()
    }

    fn delete(&mut self, inode: &Inode) -> Result<()> {
        self.begin()?;
        let ino = inode.ino() as u32;
        let size = self.disk.block_size();
        self.release(ino, |_| true)?;
        let now = (inode.cache.now() / NANOS) as u32;
        let (disk, node) = self.split(ino)?;
        let mut freed = match has_block_map(&node.raw, size)? {
            true => map::unmap_from(disk, &mut node.raw, 0)?,
            false => Vec::new(),
        };
        freed.extend(self.release_xattr(ino)?);
        self.orphan_remove(ino)?;
        self.node(ino)?
            .raw
            .set_dtime(now.max(super::layout::MIN_DELETED_DTIME));
        inode.update_attr(|attr| attr.size = 0);
        self.put_inode(inode, Stage::Early)?;
        self.disk.store.commit()?;
        // The record with no links must be on the device before the number
        // and the blocks can be used again.
        self.disk.store.barrier()?;
        self.free_after_barrier(&freed)?;
        self.disk
            .free_inode(ino, inode.kind() == FileKind::Directory)?;
        self.disk.store.commit()
    }

    /// Drop the inode's hold on its attribute block; returns it to be freed
    /// if no one else holds it.
    fn release_xattr(&mut self, ino: u32) -> Result<Option<u32>> {
        let (disk, node) = self.split(ino)?;
        let block = node.raw.acl_block();
        if block == 0 {
            return Ok(None);
        }
        let data = disk.store.block(block)?;
        let (magic, holders) = (le32(data, 0), le32(data, 4));
        if magic != XATTR_MAGIC {
            return Ok(None);
        }
        node.raw.set_acl_block(0);
        let sectors = (disk.block_size() / 512) as u32;
        node.raw
            .set_sectors(node.raw.sectors().saturating_sub(sectors));
        if holders > 1 {
            disk.store
                .edit(block, 4, 4, |out| put32(out, 0, holders - 1))?;
            return Ok(None);
        }
        Ok(Some(block))
    }
}
