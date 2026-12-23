//! What a read-write mount does with a volume that was not unmounted.
//!
//! First the whole tree is surveyed without writing. A cut rename leaves two
//! identical entries on one chain: the second is removed, the chain is never
//! freed. Anything the survey cannot explain makes the volume read-only.
//! Clusters nothing refers to are counted and left alone.

use super::dir::DIR_ENTRY_SIZE;
use super::directory::{Found, Slot};
use super::fat::{FAT_BAD, FAT_EOC_MIN, FAT_FREE, FIRST_DATA_CLUSTER};
use super::names::fold;
use super::{FatError, FatVolume};
use alloc::collections::BTreeSet;
use alloc::vec::Vec;

/// Offset of the attribute byte of a short entry.
const OFF_ATTR: usize = 11;
/// Offset of the first metadata byte after the name, attributes and case bits.
const OFF_METADATA: usize = 13;

/// What the mount-time check of a dirty volume did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RepairReport {
    /// Second names of cut renames that were removed.
    pub removed_names: u32,
    /// Directories whose ".." was pointed at their parent again.
    pub fixed_parents: u32,
    /// Long-name slots without a short entry that were removed.
    pub orphan_slots: u32,
    /// Files whose chain was cut back to their size.
    pub trimmed_files: u32,
    /// Allocated clusters nothing refers to. They are not freed.
    pub lost_clusters: u32,
}

/// One bit per cluster.
struct Bitmap(Vec<u64>);

impl Bitmap {
    fn new(bits: u32) -> Result<Self, FatError> {
        let words = (bits as usize).div_ceil(u64::BITS as usize);
        let mut map = Vec::new();
        map.try_reserve_exact(words)
            .map_err(|_| FatError::OutOfMemory)?;
        map.resize(words, 0);
        Ok(Bitmap(map))
    }

    /// Set bit `at`; false when it was set already.
    fn insert(&mut self, at: u32) -> bool {
        let (word, bit) = (at as usize / 64, 1u64 << (at % 64));
        let new = self.0[word] & bit == 0;
        self.0[word] |= bit;
        new
    }

    fn contains(&self, at: u32) -> bool {
        self.0[at as usize / 64] & (1u64 << (at % 64)) != 0
    }
}

struct Survey {
    /// First clusters of the entries seen.
    firsts: Bitmap,
    /// Every cluster of every chain seen.
    used: Bitmap,
    /// Directories in visiting order, each with its parent.
    dirs: Vec<(u32, u32)>,
    /// Entries whose first cluster an earlier entry has, each with the
    /// directory holding it.
    seconds: Vec<(u32, Found)>,
    /// Second names of empty files, and orphaned long-name slots.
    stale: Vec<Vec<Slot>>,
    /// Directories whose ".." does not name their parent: the directory, the
    /// parent and what ".." says.
    parents: Vec<(u32, u32, u32)>,
    /// Clusters that must become the end of their chain.
    trims: Vec<u32>,
    report: RepairReport,
}

/// Attributes, times, cluster and size: what a rename carries over.
fn same_metadata(a: &Found, b: &Found) -> bool {
    let (a, b) = (&a.entry.raw, &b.entry.raw);
    a[OFF_ATTR] == b[OFF_ATTR] && a[OFF_METADATA..] == b[OFF_METADATA..]
}

/// The empty files of one directory that have a second name from a cut rename.
fn empty_seconds(entries: &[Found]) -> Vec<Vec<Slot>> {
    let empty = |e: &Found| !e.entry.is_dir() && e.entry.cluster() == 0;
    let mut out = Vec::new();
    for (i, second) in entries.iter().enumerate().filter(|(_, e)| empty(e)) {
        let twin = entries[..i].iter().any(|first| {
            empty(first)
                && same_metadata(first, second)
                && (first.entry.name == second.entry.name
                    || fold(&first.name) == fold(&second.name))
        });
        if twin {
            out.push(second.slots.clone());
        }
    }
    out
}

impl FatVolume<'_> {
    /// Check a volume that was not unmounted, and repair a cut rename.
    pub(super) fn recover(&mut self) -> Result<(), FatError> {
        if !self.is_marked_dirty()? || self.read_only.is_some() {
            return Ok(());
        }
        match self.survey() {
            Ok(survey) => self.repair(survey),
            Err(FatError::Corrupt(why)) => self.refuse_writes(why),
            Err(FatError::OutOfMemory) => self.refuse_writes("not enough memory to check"),
            Err(error) => Err(error),
        }
    }

    fn refuse_writes(&mut self, why: &'static str) -> Result<(), FatError> {
        crate::println!("[fat] not unmounted and damaged ({why}): mounted read-only");
        self.read_only = Some(why);
        Ok(())
    }

    fn survey(&mut self) -> Result<Survey, FatError> {
        let bits = self.geo.last_cluster() + 1;
        let root = self.geo.root_cluster();
        let mut survey = Survey {
            firsts: Bitmap::new(bits)?,
            used: Bitmap::new(bits)?,
            dirs: Vec::from([(root, root)]),
            seconds: Vec::new(),
            stale: Vec::new(),
            parents: Vec::new(),
            trims: Vec::new(),
            report: RepairReport::default(),
        };
        survey.firsts.insert(root);
        self.claim_chain(&mut survey, root)?;
        let mut next = 0;
        while let Some(&(dir, _)) = survey.dirs.get(next) {
            self.survey_dir(&mut survey, dir)?;
            next += 1;
        }
        self.check_seconds(&survey)?;
        self.check_parents(&survey)?;
        survey.report.lost_clusters += self.count_lost(&survey.used)?;
        Ok(survey)
    }

    /// Mark the chain at `first` as used; a cluster used twice is damage.
    fn claim_chain(&mut self, survey: &mut Survey, first: u32) -> Result<Vec<u32>, FatError> {
        let chain = self.chain(first, self.geo.cluster_count())?;
        for &cluster in &chain {
            if !self.geo.is_cluster(cluster) || !survey.used.insert(cluster) {
                return Err(FatError::Corrupt("two chains share a cluster"));
            }
        }
        Ok(chain)
    }

    fn survey_dir(&mut self, survey: &mut Survey, dir: u32) -> Result<(), FatError> {
        let (entries, orphans) = self.scan_with_orphans(dir)?;
        survey.report.orphan_slots += orphans.len() as u32;
        survey
            .stale
            .extend(orphans.into_iter().map(|s| Vec::from([s])));
        let empties = empty_seconds(&entries);
        survey.report.removed_names += empties.len() as u32;
        survey.stale.extend(empties);
        for found in entries {
            self.survey_entry(survey, dir, found)?;
        }
        Ok(())
    }

    fn survey_entry(
        &mut self,
        survey: &mut Survey,
        dir: u32,
        found: Found,
    ) -> Result<(), FatError> {
        let first = found.entry.cluster();
        if first == 0 {
            return match found.entry.is_dir() || found.entry.file_size != 0 {
                true => Err(FatError::Corrupt("entry without its clusters")),
                false => Ok(()),
            };
        }
        if !self.geo.is_cluster(first) || first == self.geo.root_cluster() {
            return Err(FatError::Corrupt("entry has a bad cluster"));
        }
        if !survey.firsts.insert(first) {
            survey.seconds.push((dir, found));
            return Ok(());
        }
        let chain = self.claim_chain(survey, first)?;
        if found.entry.is_dir() {
            survey.dirs.push((first, dir));
            return self.survey_parent(survey, first, dir);
        }
        let need = (found.entry.file_size as usize).div_ceil(self.geo.cluster_bytes());
        if chain.len() < need {
            return Err(FatError::Corrupt("file size exceeds its cluster chain"));
        }
        if need > 0 && chain.len() > need {
            survey.trims.push(chain[need - 1]);
            survey.report.trimmed_files += 1;
            survey.report.lost_clusters += (chain.len() - need) as u32;
        }
        Ok(())
    }

    /// Note a ".." that does not name `parent`.
    fn survey_parent(
        &mut self,
        survey: &mut Survey,
        dir: u32,
        parent: u32,
    ) -> Result<(), FatError> {
        let image = self.dir_block(self.geo.cluster_block(dir))?;
        let slot = &image[DIR_ENTRY_SIZE..2 * DIR_ENTRY_SIZE];
        if image[..2] != *b". " || slot[..3] != *b".. " {
            return Err(FatError::Corrupt("directory without \".\" and \"..\""));
        }
        let stored = super::dir::parse_entry(slot)?.cluster();
        if stored != self.dotdot_value(parent) {
            survey.parents.push((dir, parent, stored));
            survey.report.fixed_parents += 1;
        }
        Ok(())
    }

    /// Only a cut rename of a directory leaves ".." naming another parent,
    /// and then that parent still holds the second entry.
    fn check_parents(&self, survey: &Survey) -> Result<(), FatError> {
        let explained = survey.parents.iter().all(|&(dir, _, stored)| {
            survey.seconds.iter().any(|(holder, second)| {
                second.entry.cluster() == dir && self.dotdot_value(*holder) == stored
            })
        });
        match explained {
            true => Ok(()),
            false => Err(FatError::Corrupt("\"..\" names another directory")),
        }
    }

    /// Every second entry must be a copy of the first one on its cluster.
    fn check_seconds(&mut self, survey: &Survey) -> Result<(), FatError> {
        if survey.seconds.is_empty() {
            return Ok(());
        }
        let mut wanted: BTreeSet<u32> = survey
            .seconds
            .iter()
            .map(|(_, f)| f.entry.cluster())
            .collect();
        for &(dir, _) in &survey.dirs {
            for first in self.scan(dir)? {
                let cluster = first.entry.cluster();
                if !wanted.remove(&cluster) {
                    continue;
                }
                let mut twins = survey.seconds.iter().map(|(_, s)| s);
                if twins.any(|s| s.entry.cluster() == cluster && !same_metadata(&first, s)) {
                    return Err(FatError::Corrupt("different entries share a cluster"));
                }
            }
        }
        match wanted.is_empty() {
            true => Ok(()),
            false => Err(FatError::Corrupt("entry points into another chain")),
        }
    }

    fn count_lost(&mut self, used: &Bitmap) -> Result<u32, FatError> {
        let mut lost = 0;
        for cluster in FIRST_DATA_CLUSTER..=self.geo.last_cluster() {
            let value = self.fat.entry(self.disk, &self.geo, cluster)?;
            lost += u32::from(value != FAT_FREE && value != FAT_BAD && !used.contains(cluster));
        }
        Ok(lost)
    }

    fn repair(&mut self, mut survey: Survey) -> Result<(), FatError> {
        self.set_marks(true)?;
        self.marked = true;
        self.fat.mirror(self.disk, &self.geo)?;
        for &(dir, parent, _) in &survey.parents {
            self.set_dotdot(dir, parent)?;
        }
        survey.report.removed_names += survey.seconds.len() as u32;
        let seconds = survey.seconds.iter().map(|(_, f)| &f.slots);
        for slots in survey.stale.iter().chain(seconds) {
            self.delete_slots(slots)?;
        }
        for &cluster in &survey.trims {
            self.staged.fat_alloc.insert(cluster, FAT_EOC_MIN);
        }
        self.staged.fsinfo = true;
        self.flush()?;
        crate::println!("[fat] not unmounted, checked: {:?}", survey.report);
        self.report = survey.report;
        Ok(())
    }
}
