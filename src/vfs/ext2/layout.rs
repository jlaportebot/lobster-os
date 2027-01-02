//! The on-disk records of ext2, as byte offsets into little-endian buffers.

use crate::vfs::types::{Attr, Errno, FileKind, Result};
use alloc::vec::Vec;

pub const MAGIC: u16 = 0xEF53;
pub const SUPERBLOCK_OFFSET: u64 = 1024;
pub const SUPERBLOCK_LEN: usize = 1024;
pub const ROOT_INO: u32 = 2;
pub const DESC_LEN: usize = 32;
/// Bytes of an inode record that this driver interprets.
pub const INODE_LEN: usize = 128;

/// Minimum `i_dtime` for a deleted inode so `e2fsck` never mistakes it for an
/// orphan linked-list pointer (`0 < i_dtime <= s_inodes_count`).
pub const MIN_DELETED_DTIME: u32 = 1_700_000_000;
pub const DIRECT: u64 = 12;
pub const IND_SLOT: usize = 12;
/// A symlink target shorter than this lives in the inode itself.
pub const FAST_SYMLINK_LEN: usize = 60;
pub const LINK_MAX: u32 = 32_000;

pub const STATE_VALID: u16 = 1;
pub const INCOMPAT_FILETYPE: u32 = 0x2;
pub const RO_SPARSE_SUPER: u32 = 0x1;
pub const RO_LARGE_FILE: u32 = 0x2;
/// An htree-indexed directory; cleared when a directory is changed.
pub const INDEX_FL: u32 = 0x1000;
pub const NANOS: u64 = 1_000_000_000;

pub fn le16(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

pub fn le32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

pub fn put16(data: &mut [u8], at: usize, value: u16) {
    data[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

pub fn put32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// The superblock, kept as its raw bytes so that fields this driver does not
/// know survive a write.
#[derive(Clone)]
pub struct SuperBlock(pub Vec<u8>);

macro_rules! field32 {
    ($get:ident, $at:expr) => {
        pub fn $get(&self) -> u32 {
            le32(&self.0, $at)
        }
    };
}

impl SuperBlock {
    field32!(inodes_count, 0);
    field32!(blocks_count, 4);
    field32!(reserved_blocks, 8);
    field32!(free_blocks, 12);
    field32!(free_inodes, 16);
    field32!(first_data_block, 20);
    field32!(log_block_size, 24);
    field32!(blocks_per_group, 32);
    field32!(inodes_per_group, 40);
    field32!(rev_level, 76);
    field32!(feature_incompat, 96);
    field32!(feature_ro_compat, 100);
    field32!(last_orphan, 232);

    pub fn set_last_orphan(&mut self, ino: u32) {
        put32(&mut self.0, 232, ino);
    }

    pub fn magic(&self) -> u16 {
        le16(&self.0, 56)
    }

    pub fn state(&self) -> u16 {
        le16(&self.0, 58)
    }

    pub fn set_state(&mut self, state: u16) {
        put16(&mut self.0, 58, state);
    }

    pub fn set_free(&mut self, blocks: u32, inodes: u32) {
        put32(&mut self.0, 12, blocks);
        put32(&mut self.0, 16, inodes);
    }

    pub fn add_ro_compat(&mut self, feature: u32) {
        let features = self.feature_ro_compat() | feature;
        put32(&mut self.0, 100, features);
    }

    pub fn first_ino(&self) -> u32 {
        match self.rev_level() {
            0 => 11,
            _ => le32(&self.0, 84),
        }
    }

    pub fn inode_size(&self) -> usize {
        match self.rev_level() {
            0 => INODE_LEN,
            _ => usize::from(le16(&self.0, 88)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GroupDesc {
    pub block_bitmap: u32,
    pub inode_bitmap: u32,
    pub inode_table: u32,
    pub free_blocks: u16,
    pub free_inodes: u16,
    pub used_dirs: u16,
}

impl GroupDesc {
    pub fn read(data: &[u8]) -> Self {
        GroupDesc {
            block_bitmap: le32(data, 0),
            inode_bitmap: le32(data, 4),
            inode_table: le32(data, 8),
            free_blocks: le16(data, 12),
            free_inodes: le16(data, 14),
            used_dirs: le16(data, 16),
        }
    }

    /// Store the counts, the only part that changes.
    pub fn write_counts(&self, data: &mut [u8]) {
        put16(data, 12, self.free_blocks);
        put16(data, 14, self.free_inodes);
        put16(data, 16, self.used_dirs);
    }
}

/// One inode record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawInode(pub [u8; INODE_LEN]);

impl RawInode {
    pub fn zeroed() -> Self {
        RawInode([0; INODE_LEN])
    }

    pub fn mode(&self) -> u16 {
        le16(&self.0, 0)
    }

    pub fn links(&self) -> u16 {
        le16(&self.0, 26)
    }

    /// Sectors of 512 bytes held, the extended attribute block included.
    pub fn sectors(&self) -> u32 {
        le32(&self.0, 28)
    }

    pub fn set_sectors(&mut self, sectors: u32) {
        put32(&mut self.0, 28, sectors);
    }

    pub fn flags(&self) -> u32 {
        le32(&self.0, 32)
    }

    pub fn set_flags(&mut self, flags: u32) {
        put32(&mut self.0, 32, flags);
    }

    /// Block pointer `slot` of the 15.
    pub fn block(&self, slot: usize) -> u32 {
        le32(&self.0, 40 + 4 * slot)
    }

    pub fn set_block(&mut self, slot: usize, block: u32) {
        put32(&mut self.0, 40 + 4 * slot, block);
    }

    pub fn acl_block(&self) -> u32 {
        le32(&self.0, 104)
    }

    pub fn set_acl_block(&mut self, block: u32) {
        put32(&mut self.0, 104, block);
    }

    pub fn dtime(&self) -> u32 {
        le32(&self.0, 20)
    }

    pub fn set_dtime(&mut self, seconds: u32) {
        put32(&mut self.0, 20, seconds);
    }

    /// The bytes of the block pointers, where a short symlink target lives.
    pub fn inline_data(&self) -> &[u8] {
        &self.0[40..40 + FAST_SYMLINK_LEN]
    }

    pub fn set_inline_data(&mut self, data: &[u8]) {
        self.0[40..40 + data.len()].copy_from_slice(data);
    }

    pub fn kind(&self) -> Result<FileKind> {
        Ok(match self.mode() & 0xF000 {
            0x1000 => FileKind::Fifo,
            0x2000 => FileKind::CharDevice,
            0x4000 => FileKind::Directory,
            0x6000 => FileKind::BlockDevice,
            0x8000 => FileKind::Regular,
            0xA000 => FileKind::Symlink,
            0xC000 => FileKind::Socket,
            _ => return Err(Errno::EIO),
        })
    }

    fn id(&self, low: usize, high: usize) -> u32 {
        u32::from(le16(&self.0, low)) | u32::from(le16(&self.0, high)) << 16
    }

    fn time(&self, at: usize) -> u64 {
        u64::from(le32(&self.0, at)) * NANOS
    }

    pub fn attr(&self) -> Result<Attr> {
        let kind = self.kind()?;
        let mut size = u64::from(le32(&self.0, 4));
        if kind == FileKind::Regular {
            size |= u64::from(le32(&self.0, 108)) << 32;
        }
        let rdev = match kind {
            FileKind::CharDevice | FileKind::BlockDevice => match self.block(0) {
                0 => self.block(1),
                old => old,
            },
            _ => 0,
        };
        Ok(Attr {
            kind,
            mode: u32::from(self.mode() & 0o7777),
            nlink: u32::from(self.links()),
            uid: self.id(2, 120),
            gid: self.id(24, 122),
            rdev: u64::from(rdev),
            size,
            blocks: u64::from(self.sectors()),
            atime: self.time(8),
            ctime: self.time(12),
            mtime: self.time(16),
        })
    }

    /// Store what `attr` says. Block pointers and the sector count belong to
    /// the block map and are not touched.
    pub fn set_attr(&mut self, attr: &Attr) {
        let data = &mut self.0;
        put16(data, 0, (attr.kind.mode_bits() | attr.mode) as u16);
        put16(data, 2, attr.uid as u16);
        put16(data, 120, (attr.uid >> 16) as u16);
        put16(data, 24, attr.gid as u16);
        put16(data, 122, (attr.gid >> 16) as u16);
        put16(data, 26, attr.nlink as u16);
        put32(data, 4, attr.size as u32);
        if attr.kind == FileKind::Regular {
            put32(data, 108, (attr.size >> 32) as u32);
        }
        if matches!(attr.kind, FileKind::CharDevice | FileKind::BlockDevice) {
            // Old 8:8 numbers live in the first pointer, larger ones in the second.
            let dev = attr.rdev as u32;
            let (old, new) = match u16::try_from(dev) {
                Ok(_) => (dev, 0),
                Err(_) => (0, dev),
            };
            put32(data, 40, old);
            put32(data, 44, new);
        }
        put32(data, 8, (attr.atime / NANOS) as u32);
        put32(data, 12, (attr.ctime / NANOS) as u32);
        put32(data, 16, (attr.mtime / NANOS) as u32);
    }
}
