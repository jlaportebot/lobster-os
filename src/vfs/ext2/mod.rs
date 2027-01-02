//! ext2 on the file layer: pages of data go through the page cache, metadata
//! through a small ordered block cache, several volumes can be mounted.
//!
//! # Write order
//! There is no journal. Every change reaches the device in three stages with a
//! barrier between them: bitmaps and the content of new metadata blocks, then
//! inode records, then the pointers and directory entries that make them
//! reachable. On removal the pointer goes first, then a barrier, then the
//! bitmaps. A power cut leaves at worst blocks and inodes that are marked used
//! and not reachable, and counts that are too high; a rename across
//! directories may leave a directory reachable by both names. `s_state` says
//! "needs a check" from the first change until a sync.
//!
//! Attributes, size and link counts are written by [`InodeOps::flush_inode`],
//! which writes the whole record and may be called at any time, repeatedly.
//! Names are made durable in order by the operations themselves.
//!
//! # Removed files that are still open
//! They are freed at the last close. After a power cut before that, the inode
//! and its blocks stay marked used: nothing else is given them, the volume
//! stays marked as needing a check, and `e2fsck` frees them. There is no
//! orphan list (`s_last_orphan`), so without `e2fsck` the space stays lost.
//!
//! # Locks
//! One sleeping lock per volume covers all of its metadata. Every operation,
//! the eviction of an inode included, takes that lock and under it only the
//! spinlocks of the live-inode table, of inode attributes and of the block
//! device. It never takes an inode's io lock or a page cache lock, so a caller
//! may hold those (the order is io lock, then volume lock). No inode is
//! dropped while the volume lock is held, because dropping one takes it.
//!
//! A volume that has failed a write or a barrier refuses further changes.
//!
//! [`InodeOps::flush_inode`]: crate::vfs::inode::InodeOps::flush_inode

mod alloc;
mod data;
mod dir;
pub mod layout;
mod map;
mod names;
mod ops;
mod orphan;
pub mod store;
mod volume;

pub use volume::Ext2Fs;
