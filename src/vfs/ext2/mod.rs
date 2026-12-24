//! ext2 on the file layer: pages of data go through the page cache, metadata
//! through a small ordered block cache, several volumes can be mounted.
//!
//! There is no journal. Instead the writes are ordered so that a power cut
//! leaves at worst blocks and inodes that are marked used and not reachable,
//! and counts that are too high: data, bitmaps and new inodes first, then a
//! barrier, then what points to them; on removal the pointer first, then a
//! barrier, then the bitmaps. A rename across directories may also leave a
//! directory reachable by both names.
//!
//! One lock per volume covers all of its metadata. A volume that has failed a
//! write or a barrier refuses further changes.

mod alloc;
mod data;
mod dir;
pub mod layout;
mod map;
mod names;
mod ops;
pub mod store;
mod volume;

pub use volume::Ext2Fs;
