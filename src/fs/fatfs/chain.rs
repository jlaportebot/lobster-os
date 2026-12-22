//! Cluster chains as the volume currently means them: disk plus staged changes.

use super::fat::{is_eoc, FAT_EOC_MIN, FAT_FREE, FIRST_DATA_CLUSTER};
use super::{FatError, FatVolume};
use alloc::collections::BTreeSet;
use alloc::vec::Vec;

impl FatVolume<'_> {
    /// The FAT entry of `cluster`.
    pub(super) fn fat_get(&mut self, cluster: u32) -> Result<u32, FatError> {
        if !self.geo.is_cluster(cluster) {
            return Err(FatError::Corrupt("cluster out of range"));
        }
        match self.staged.fat_value(cluster) {
            Some(value) => Ok(value),
            None => self.fat.entry(self.disk, &self.geo, cluster),
        }
    }

    /// The clusters of the chain at `start` (0 means no chain). Loops, bad
    /// links and chains longer than `limit` are `Corrupt`.
    pub(super) fn chain(&mut self, start: u32, limit: u32) -> Result<Vec<u32>, FatError> {
        let mut out = Vec::new();
        if start == 0 {
            return Ok(out);
        }
        // Brent's cycle detection: constant memory, stops within a few laps.
        let (mut current, mut mark, mut power, mut steps) = (start, start, 1u32, 0u32);
        loop {
            if out.len() >= limit as usize {
                return Err(FatError::Corrupt("cluster chain too long"));
            }
            out.try_reserve(1).map_err(|_| FatError::OutOfMemory)?;
            out.push(current);
            let next = self.fat_get(current)?;
            if is_eoc(next) {
                return Ok(out);
            }
            if next == mark {
                return Err(FatError::Corrupt("cluster chain loop"));
            }
            steps += 1;
            if steps == power {
                (mark, power, steps) = (next, power.saturating_mul(2), 0);
            }
            current = next;
        }
    }

    /// True when a cluster that is free on disk may be handed out. Clusters
    /// waiting to be freed stay taken until the flush that frees them, and the
    /// root never is free.
    fn is_available(&self, cluster: u32) -> bool {
        cluster != self.geo.root_cluster() && self.staged.fat_value(cluster).is_none()
    }

    /// The first available cluster in `from..=to`.
    fn find_free_in(&mut self, mut from: u32, to: u32) -> Result<Option<u32>, FatError> {
        while let Some(cluster) = self.fat.next_free(self.disk, &self.geo, from, to)? {
            if self.is_available(cluster) {
                return Ok(Some(cluster));
            }
            from = cluster + 1;
        }
        Ok(None)
    }

    /// The first available cluster at or after `hint`, wrapping once.
    pub(super) fn find_free(&mut self, hint: u32) -> Result<Option<u32>, FatError> {
        let last = self.geo.last_cluster();
        let start = hint.clamp(FIRST_DATA_CLUSTER, last);
        match self.find_free_in(start, last)? {
            Some(cluster) => Ok(Some(cluster)),
            None => self.find_free_in(FIRST_DATA_CLUSTER, start - 1),
        }
    }

    /// Stage one new end-of-chain cluster.
    pub(super) fn alloc_cluster(&mut self) -> Result<u32, FatError> {
        let cluster = self.find_free(self.free_hint)?.ok_or(FatError::NoSpace)?;
        self.staged.fat_alloc.insert(cluster, FAT_EOC_MIN);
        self.staged.fsinfo = true;
        self.free_hint = cluster.saturating_add(1);
        Ok(cluster)
    }

    /// Stage freeing the whole chain at `start`.
    pub(super) fn free_chain(&mut self, start: u32) -> Result<(), FatError> {
        let chain = self.chain(start, self.geo.cluster_count())?;
        if chain.contains(&self.geo.root_cluster()) {
            return Err(FatError::Corrupt("chain runs into the root directory"));
        }
        self.staged.fsinfo |= !chain.is_empty();
        self.staged.fat_free.extend(chain);
        Ok(())
    }

    /// Free clusters, counting those a staged change releases or takes.
    pub fn free_clusters(&mut self) -> Result<u32, FatError> {
        let mut free = self.fat.count_free(self.disk, &self.geo)?;
        let touched: BTreeSet<u32> = self
            .staged
            .fat_alloc
            .keys()
            .chain(self.staged.fat_free.iter())
            .copied()
            .collect();
        for cluster in touched {
            let was = self.fat.entry(self.disk, &self.geo, cluster)? == FAT_FREE;
            let is = self.fat_get(cluster)? == FAT_FREE;
            if was && !is {
                free -= 1;
            } else if !was && is {
                free += 1;
            }
        }
        Ok(free)
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::fs::fatfs::tests_disk::TestDisk;

    fn volume(disk: &TestDisk) -> FatVolume<'_> {
        FatVolume::mount(disk, 0).expect("mount")
    }

    #[test]
    fn fat_get_set_round_trip() {
        let disk = TestDisk::formatted();
        let mut vol = volume(&disk);
        assert!(is_eoc(vol.fat_get(2).expect("root")));
        vol.staged.fat_alloc.insert(3, FAT_EOC_MIN);
        assert_eq!(vol.fat_get(3), Ok(FAT_EOC_MIN));
        vol.staged.fat_alloc.insert(3, 4);
        assert_eq!(vol.fat_get(3), Ok(4));
        vol.flush().expect("flush");
        assert_eq!(volume(&disk).fat_get(3), Ok(4));
    }

    #[test]
    fn fat_get_rejects_bad_cluster() {
        let disk = TestDisk::formatted();
        let mut vol = volume(&disk);
        assert!(vol.fat_get(1).is_err());
        assert!(vol.fat_get(vol.geo.last_cluster() + 1).is_err());
    }

    #[test]
    fn walk_chain_works() {
        let disk = TestDisk::formatted();
        assert_eq!(volume(&disk).chain(2, 8), Ok(vec![2]));
    }

    #[test]
    fn walk_chain_rejects_loop() {
        let disk = TestDisk::formatted();
        let mut vol = volume(&disk);
        for (from, to) in [(3, 4), (4, 5), (5, 4)] {
            vol.staged.fat_alloc.insert(from, to);
        }
        assert_eq!(
            vol.chain(3, u32::MAX),
            Err(FatError::Corrupt("cluster chain loop"))
        );
    }

    #[test]
    fn walk_chain_rejects_out_of_range() {
        let disk = TestDisk::formatted();
        let mut vol = volume(&disk);
        vol.staged.fat_alloc.insert(3, 0x0FFF_FFF0);
        assert!(vol.chain(3, u32::MAX).is_err());
    }

    #[test]
    fn find_free_finds_first() {
        let disk = TestDisk::formatted();
        assert_eq!(volume(&disk).find_free(2), Ok(Some(3)));
    }

    #[test]
    fn alloc_cluster_marks_eoc() {
        let disk = TestDisk::formatted();
        let mut vol = volume(&disk);
        let cluster = vol.alloc_cluster().expect("alloc");
        assert!(cluster >= 3);
        assert!(is_eoc(vol.fat_get(cluster).expect("read")));
        assert_eq!(vol.free_hint, cluster + 1);
    }

    #[test]
    fn free_chain_zeros_fat() {
        let disk = TestDisk::formatted();
        let mut vol = volume(&disk);
        let first = vol.alloc_cluster().expect("a");
        let second = vol.alloc_cluster().expect("b");
        vol.staged.fat_alloc.insert(first, second);
        vol.free_chain(first).expect("free");
        assert_eq!(vol.fat_get(first), Ok(FAT_FREE));
        assert_eq!(vol.fat_get(second), Ok(FAT_FREE));
    }

    #[test]
    fn freed_clusters_stay_taken_until_flushed() {
        let disk = TestDisk::formatted();
        let mut vol = volume(&disk);
        let first = vol.alloc_cluster().expect("alloc");
        vol.free_chain(first).expect("free");
        assert_ne!(vol.find_free(first), Ok(Some(first)));
        vol.flush().expect("flush");
        assert_eq!(vol.find_free(first), Ok(Some(first)));
    }

    #[test]
    fn free_chain_ignores_zero() {
        let disk = TestDisk::formatted();
        volume(&disk).free_chain(0).expect("free of empty file");
    }

    #[test]
    fn count_free_decreases_on_alloc() {
        let disk = TestDisk::formatted();
        let mut vol = volume(&disk);
        let before = vol.free_clusters().expect("before");
        vol.alloc_cluster().expect("alloc");
        assert_eq!(vol.free_clusters(), Ok(before - 1));
    }

    #[test]
    fn first_free_returns_first() {
        let disk = TestDisk::formatted();
        assert_eq!(volume(&disk).find_free(FIRST_DATA_CLUSTER), Ok(Some(3)));
    }
}
