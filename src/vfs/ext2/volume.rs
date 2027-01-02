//! A mounted volume: mount checks, the inode table in memory, sync.

use super::alloc::Disk;
use super::dir::DirIndex;
use super::layout::*;
use super::ops::Ext2Node;
use super::store::{Device, Store, SECTOR};
use crate::sync::spinlock::Spinlock;
use crate::vfs::cache::PageCache;
use crate::vfs::inode::{next_dev, Backing, FileSystem, Inode};
use crate::vfs::types::{Attr, Errno, Result, StatFs, NAME_MAX};
use crate::vfs::wait::SleepLock;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

/// What is known of one inode beyond its attributes.
pub struct Node {
    /// The record as last written.
    pub raw: RawInode,
    pub index: Option<DirIndex>,
    /// Data blocks reserved for each dirty page.
    pub reserved_pages: BTreeMap<u64, u64>,
    /// Indirect blocks reserved for them: slot, level and index prefix.
    pub reserved_tables: BTreeSet<(usize, usize, [usize; 2])>,
}

impl Node {
    pub fn new(raw: RawInode) -> Self {
        Node {
            raw,
            index: None,
            reserved_pages: BTreeMap::new(),
            reserved_tables: BTreeSet::new(),
        }
    }
}

pub struct Volume {
    pub disk: Disk,
    pub nodes: BTreeMap<u32, Node>,
}

/// When a change to an inode record reaches the device.
#[derive(Clone, Copy)]
pub enum Stage {
    Early,
    Late,
}

impl Volume {
    pub fn node(&mut self, ino: u32) -> Result<&mut Node> {
        if !self.nodes.contains_key(&ino) {
            let (block, at) = self.disk.inode_position(ino)?;
            let mut raw = RawInode::zeroed();
            let data = self.disk.store.block(block)?;
            raw.0.copy_from_slice(&data[at..at + INODE_LEN]);
            self.nodes.insert(ino, Node::new(raw));
        }
        self.nodes.get_mut(&ino).ok_or(Errno::EIO)
    }

    /// Write the record of `ino` with the attributes of `inode`.
    pub fn put_inode(&mut self, inode: &Inode, stage: Stage) -> Result<()> {
        let ino = inode.ino() as u32;
        let (block, at) = self.disk.inode_position(ino)?;
        let node = self.node(ino)?;
        inode.update_attr(|attr| attr.blocks = u64::from(node.raw.sectors()));
        let attr = inode.attr();
        node.raw.set_attr(&attr);
        let bytes = node.raw.0;
        if attr.size > i32::MAX as u64 {
            self.need_large_files()?;
        }
        match stage {
            Stage::Early => self
                .disk
                .store
                .edit(block, at, INODE_LEN, |out| out.copy_from_slice(&bytes)),
            Stage::Late => self.disk.store.later(block, at, &bytes),
        }
    }

    fn need_large_files(&mut self) -> Result<()> {
        if self.disk.sb.feature_ro_compat() & RO_LARGE_FILE != 0 {
            return Ok(());
        }
        self.disk.sb.add_ro_compat(RO_LARGE_FILE);
        let size = self.disk.block_size() as u64;
        let block = (SUPERBLOCK_OFFSET / size) as u32;
        let at = (SUPERBLOCK_OFFSET % size) as usize + 100;
        let features = self.disk.sb.feature_ro_compat();
        self.disk
            .store
            .edit(block, at, 4, |out| put32(out, 0, features))
    }

    /// Before any change: refuse on a read-only volume and mark it dirty.
    pub fn begin(&mut self) -> Result<()> {
        self.disk.store.check_writable()?;
        if self.disk.sb.feature_ro_compat() & !(RO_SPARSE_SUPER | RO_LARGE_FILE) != 0 {
            return Err(Errno::EROFS);
        }
        self.disk.mark_dirty()
    }
}

pub struct Shared {
    pub dev: u64,
    pub cache: Arc<PageCache>,
    pub volume: SleepLock<Volume>,
    /// One inode per number. Never held together with the volume lock's
    /// release of an inode.
    live: Spinlock<BTreeMap<u32, Weak<Inode>>>,
    /// The largest file the block map can address.
    pub max_file_size: u64,
    /// `s_state` as found, restored by a sync.
    clean_state: u16,
}

impl Shared {
    fn live(&self, ino: u32) -> Option<Arc<Inode>> {
        self.live.lock().get(&ino).and_then(Weak::upgrade)
    }

    /// The inode numbered `ino`. The caller holds the volume lock.
    pub fn inode(self: &Arc<Self>, volume: &mut Volume, ino: u32) -> Result<Arc<Inode>> {
        if let Some(inode) = self.live(ino) {
            return Ok(inode);
        }
        let attr = volume.node(ino)?.raw.attr()?;
        Ok(self.build(ino, attr))
    }

    pub fn build(self: &Arc<Self>, ino: u32, attr: Attr) -> Arc<Inode> {
        let ops = Box::new(Ext2Node {
            fs: self.clone(),
            ino,
        });
        let id = (self.dev, u64::from(ino));
        let inode = Inode::new(id, attr, ops, self.cache.clone(), Backing::Disk);
        self.live.lock().insert(ino, Arc::downgrade(&inode));
        inode
    }

    /// Forget a dead inode; false if the number already has a new one.
    pub fn retire(&self, ino: u32) -> bool {
        let mut live = self.live.lock();
        let dead = live.get(&ino).is_none_or(|weak| weak.strong_count() == 0);
        if dead {
            live.remove(&ino);
        }
        dead
    }
}

pub struct Ext2Fs {
    shared: Arc<Shared>,
    root: Arc<Inode>,
}

fn check_geometry(sb: &SuperBlock, sectors: u64) -> Result<usize> {
    if sb.magic() != MAGIC || sb.log_block_size() > 2 {
        return Err(Errno::EINVAL);
    }
    let size = 1024usize << sb.log_block_size();
    let per_group_max = size as u32 * 8;
    let inode_size = sb.inode_size();
    let groups_ok = (1..=per_group_max).contains(&sb.blocks_per_group())
        && (1..=per_group_max).contains(&sb.inodes_per_group());
    let inodes_ok = inode_size >= INODE_LEN && inode_size <= size && inode_size.is_power_of_two();
    let extent_ok = sb.blocks_count() > sb.first_data_block()
        && u64::from(sb.blocks_count()) * (size / SECTOR) as u64 <= sectors
        && sb.first_data_block() == u32::from(size == 1024);
    let known = sb.feature_incompat() & !INCOMPAT_FILETYPE == 0;
    match groups_ok && inodes_ok && extent_ok && known {
        true => Ok(size),
        false => Err(Errno::EINVAL),
    }
}

fn read_groups(store: &mut Store, sb: &SuperBlock) -> Result<Vec<GroupDesc>> {
    let data_blocks = sb.blocks_count() - sb.first_data_block();
    let count = data_blocks.div_ceil(sb.blocks_per_group()) as usize;
    if u64::from(sb.inodes_count()) > count as u64 * u64::from(sb.inodes_per_group()) {
        return Err(Errno::EINVAL);
    }
    let per_block = store.block_size() / DESC_LEN;
    let table = sb.first_data_block() + 1;
    let mut groups = Vec::with_capacity(count);
    for group in 0..count {
        let block = store.block(table + (group / per_block) as u32)?;
        let desc = GroupDesc::read(&block[group % per_block * DESC_LEN..]);
        let last = desc
            .block_bitmap
            .max(desc.inode_bitmap)
            .max(desc.inode_table);
        if last >= sb.blocks_count() {
            return Err(Errno::EINVAL);
        }
        groups.push(desc);
    }
    Ok(groups)
}

fn open_disk(device: Device, start: u64) -> Result<Disk> {
    let sectors = device.total_blocks().saturating_sub(start);
    // On the heap: kernel stacks are small.
    let mut sb = SuperBlock(alloc::vec![0; SUPERBLOCK_LEN]);
    let first = start + SUPERBLOCK_OFFSET / SECTOR as u64;
    device
        .read_blocks(first, &mut sb.0, SUPERBLOCK_LEN / SECTOR)
        .map_err(|_| Errno::EIO)?;
    let size = check_geometry(&sb, sectors)?;
    let mut store = Store::new(device, start, size);
    let groups = read_groups(&mut store, &sb)?;
    Ok(Disk {
        store,
        sb,
        groups,
        reserved: 0,
        marked_dirty: false,
    })
}

fn max_file_size(block_size: u64) -> u64 {
    let ptrs = block_size / 4;
    (DIRECT + ptrs + ptrs * ptrs + ptrs * ptrs * ptrs) * block_size
}

impl Ext2Fs {
    /// Mount the volume that begins at sector `start` of `device`, and mark
    /// it dirty unless it is read-only.
    ///
    /// # Errors
    /// `EINVAL` when it is not an ext2 volume this driver can read, `EIO`.
    pub fn mount(device: Device, start: u64, cache: Arc<PageCache>) -> Result<Arc<Ext2Fs>> {
        let mut disk = open_disk(device, start)?;
        let clean_state = disk.sb.state();
        if clean_state & STATE_VALID == 0 {
            disk.recount()?;
        }
        let mut volume = Volume {
            disk,
            nodes: BTreeMap::new(),
        };
        // A read-only volume stays mounted; changes to it fail.
        match volume.begin() {
            Ok(()) | Err(Errno::EROFS) => {}
            Err(e) => return Err(e),
        }
        volume.recover_orphans()?;
        let attr = volume.node(ROOT_INO)?.raw.attr()?;
        let block_size = volume.disk.block_size() as u64;
        let shared = Arc::new(Shared {
            dev: next_dev(),
            cache,
            volume: SleepLock::new(volume),
            live: Spinlock::new(BTreeMap::new()),
            max_file_size: max_file_size(block_size),
            clean_state,
        });
        let root = shared.build(ROOT_INO, attr);
        Ok(Arc::new(Ext2Fs { shared, root }))
    }
}

impl FileSystem for Ext2Fs {
    fn root(&self) -> Result<Arc<Inode>> {
        Ok(self.root.clone())
    }

    fn statfs(&self) -> Result<StatFs> {
        let volume = self.shared.volume.lock();
        let disk = &volume.disk;
        let free = disk.free_blocks().saturating_sub(disk.reserved);
        let root_only = u64::from(disk.sb.reserved_blocks());
        Ok(StatFs {
            magic: u64::from(MAGIC),
            bsize: disk.block_size() as u64,
            blocks: u64::from(disk.sb.blocks_count()),
            bfree: free,
            bavail: free.saturating_sub(root_only),
            files: u64::from(disk.sb.inodes_count()),
            ffree: disk.free_inodes(),
            namelen: NAME_MAX as u64,
        })
    }

    /// Write the counts and mark the volume clean until the next change.
    fn sync(&self) -> Result<()> {
        let mut volume = self.shared.volume.lock();
        match volume.disk.store.check_writable() {
            // Nothing was ever changed on a read-only device.
            Err(_) if !volume.disk.marked_dirty => Ok(()),
            Err(_) => Err(Errno::EIO),
            Ok(()) => {
                // A file removed but still open is freed at its last close;
                // until then the volume needs a check.
                let orphans = volume.nodes.values().any(|node| node.raw.links() == 0);
                if !orphans && volume.disk.sb.last_orphan() != 0 {
                    volume.recover_orphans()?;
                }
                let state = match orphans {
                    true => self.shared.clean_state & !STATE_VALID,
                    false => self.shared.clean_state,
                };
                volume.disk.mark_clean(state)
            }
        }
    }
}
