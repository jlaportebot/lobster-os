//! Changes made by operations but not yet on disk, kept by kind so `flush` can
//! write them in a safe order.

use super::disk::Block;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;

/// One ordered change to something already reachable on disk.
#[derive(Clone)]
pub(super) enum Step {
    /// New image of a directory block.
    Dir(u64, Arc<Block>),
    /// Link a directory's last cluster to a new one.
    Link(u32, u32),
}

/// The staged change set. Cloning is cheap: buffers are shared.
#[derive(Clone, Default)]
pub(super) struct Staged {
    /// Blocks of existing clusters that get bytes past a file's old end.
    pub(super) blocks: BTreeMap<u64, Arc<Block>>,
    /// A truncate is staged.
    pub(super) shrunk: bool,
    /// Whole content of newly allocated clusters.
    pub(super) data: BTreeMap<u32, Arc<Vec<u8>>>,
    /// FAT entries of newly allocated clusters.
    pub(super) fat_alloc: BTreeMap<u32, u32>,
    /// Directory blocks and directory chain links, in the order they happened.
    pub(super) steps: VecDeque<Step>,
    /// Latest staged image of every directory block in `steps`.
    pub(super) dir: BTreeMap<u64, Arc<Block>>,
    /// The `Link` steps, for reading chains.
    pub(super) links: BTreeMap<u32, u32>,
    /// Clusters of replaced or deleted chains, to be set free.
    pub(super) fat_free: BTreeSet<u32>,
    /// The free count in FSInfo is out of date.
    pub(super) fsinfo: bool,
}

impl Staged {
    /// True when `flush` has nothing to write.
    pub(super) fn is_empty(&self) -> bool {
        self.data.is_empty()
            && self.blocks.is_empty()
            && self.fat_alloc.is_empty()
            && self.steps.is_empty()
            && self.fat_free.is_empty()
            && !self.fsinfo
    }

    /// The staged value of a FAT entry, if any change touches it.
    pub(super) fn fat_value(&self, cluster: u32) -> Option<u32> {
        if self.fat_free.contains(&cluster) {
            return Some(super::fat::FAT_FREE);
        }
        self.fat_alloc
            .get(&cluster)
            .or_else(|| self.links.get(&cluster))
            .copied()
    }

    /// Stage a new image of directory block `lba`. Consecutive changes to one
    /// block become one write, which only makes them more atomic.
    pub(super) fn put_dir(&mut self, lba: u64, image: Block) {
        let image = Arc::new(image);
        self.dir.insert(lba, image.clone());
        match self.steps.back_mut() {
            Some(Step::Dir(last, old)) if *last == lba => *old = image,
            _ => self.steps.push_back(Step::Dir(lba, image)),
        }
    }

    /// Stage the link `prev -> next` of a chain that grows.
    pub(super) fn link(&mut self, prev: u32, next: u32) {
        if let Some(value) = self.fat_alloc.get_mut(&prev) {
            *value = next;
        } else {
            self.links.insert(prev, next);
            self.steps.push_back(Step::Link(prev, next));
        }
    }
}
