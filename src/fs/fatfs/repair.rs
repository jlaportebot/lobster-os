//! What a read-write mount does with a volume that was not unmounted.
//!
//! First the whole tree is surveyed without writing. A cut rename can leave
//! two names on one chain, the old one marked: the marked one is removed and
//! the chain is never freed. A mark on the only name means the rename did not
//! happen, and is cleared. Anything else the survey cannot explain, two
//! unmarked names included, makes the volume read-only. Clusters nothing
//! refers to are counted and left alone.

use super::dir::{DIR_ENTRY_SIZE, MOVING, OFF_TENTHS};
use super::directory::{Found, Slot};
use super::fat::{FAT_BAD, FAT_EOC_MIN, FAT_FREE, FIRST_DATA_CLUSTER};
use super::names::fold;
use super::{FatError, FatVolume};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Offset of the attribute byte of a short entry.
const OFF_ATTR: usize = 11;
/// Offset of the first metadata byte a rename carries over unchanged.
const OFF_METADATA: usize = OFF_TENTHS + 1;

/// What the mount-time check of a dirty volume did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RepairReport {
    /// Old names of cut renames that were removed.
    pub removed_names: u32,
    /// Marks of renames that did not happen, cleared.
    pub cleared_marks: u32,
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
    /// Directories in visiting order, each with the directory holding it.
    dirs: Vec<(u32, u32)>,
    /// What ".." says in each of `dirs`, in the same order.
    dotdots: Vec<u32>,
    /// Entries that carry the rename mark.
    marked: Vec<Found>,
    /// Entries whose first cluster an earlier entry has, each with the
    /// directory holding it.
    seconds: Vec<(u32, Found)>,
    /// Entry sets to remove: old names and orphaned long-name slots.
    stale: Vec<Vec<Slot>>,
    /// Directories whose ".." must name the parent given.
    parents: Vec<(u32, u32)>,
    /// Clusters that must become the end of their chain.
    trims: Vec<u32>,
    report: RepairReport,
}

/// Attributes, times, cluster and size: what a rename carries over.
fn same_metadata(a: &Found, b: &Found) -> bool {
    let (a, b) = (&a.entry.raw, &b.entry.raw);
    a[OFF_ATTR] == b[OFF_ATTR] && a[OFF_METADATA..] == b[OFF_METADATA..]
}

fn is_marked(found: &Found) -> bool {
    found.entry.raw[OFF_TENTHS] == MOVING
}

/// An empty file has no chain to share, so a marked one finds its new name
/// only in its own directory. Returns it if that name is there.
fn has_empty_twin(entries: &[Found], old: &Found) -> bool {
    entries.iter().any(|new| {
        !is_marked(new)
            && !new.entry.is_dir()
            && new.entry.cluster() == 0
            && same_metadata(new, old)
            && (new.entry.name == old.entry.name || fold(&new.name) == fold(&old.name))
    })
}

/// The names one chain has, with the directory holding each.
struct Names(Vec<(u32, Found)>);

impl Names {
    /// Which name stays: the only unmarked one, if the rest are its copies.
    fn keeper(&self) -> Result<usize, FatError> {
        let mut unmarked = self.0.iter().enumerate().filter(|(_, n)| !is_marked(&n.1));
        let (Some((keep, kept)), None) = (unmarked.next(), unmarked.next()) else {
            return Err(FatError::Corrupt("two names for one file, neither marked"));
        };
        match self
            .0
            .iter()
            .all(|(_, other)| same_metadata(&kept.1, other))
        {
            true => Ok(keep),
            false => Err(FatError::Corrupt("different entries share a cluster")),
        }
    }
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
            dotdots: Vec::from([0]),
            marked: Vec::new(),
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
        self.settle_shared(&mut survey)?;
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
        for old in entries.iter().filter(|e| is_marked(e)) {
            if old.entry.is_dir() || old.entry.cluster() != 0 {
                survey.marked.push(old.clone());
            } else if has_empty_twin(&entries, old) {
                survey.report.removed_names += 1;
                survey.stale.push(old.slots.clone());
            } else {
                survey.marked.push(old.clone());
            }
        }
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
            return self.survey_dotdot(survey, first);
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

    /// Note what ".." of the directory `dir` says.
    fn survey_dotdot(&mut self, survey: &mut Survey, dir: u32) -> Result<(), FatError> {
        let image = self.dir_block(self.geo.cluster_block(dir))?;
        let slot = &image[DIR_ENTRY_SIZE..2 * DIR_ENTRY_SIZE];
        if image[..2] != *b". " || slot[..3] != *b".. " {
            return Err(FatError::Corrupt("directory without \".\" and \"..\""));
        }
        survey
            .dotdots
            .push(super::dir::parse_entry(slot)?.cluster());
        Ok(())
    }

    /// Decide every shared chain and every mark, then check every "..".
    fn settle_shared(&mut self, survey: &mut Survey) -> Result<(), FatError> {
        let shared = self.shared_names(survey)?;
        for (&cluster, names) in &shared {
            let keep = names.keeper()?;
            for (i, (_, old)) in names.0.iter().enumerate() {
                if i != keep {
                    survey.report.removed_names += 1;
                    survey.stale.push(old.slots.clone());
                }
            }
            if let Some(dir) = survey.dirs.iter_mut().find(|d| d.0 == cluster) {
                dir.1 = names.0[keep].0;
            }
        }
        survey
            .marked
            .retain(|f| !shared.contains_key(&f.entry.cluster()));
        survey.report.cleared_marks = survey.marked.len() as u32;
        self.check_parents(survey, &shared)
    }

    /// All names of each cluster that more than one entry starts at.
    fn shared_names(&mut self, survey: &Survey) -> Result<BTreeMap<u32, Names>, FatError> {
        let mut shared: BTreeMap<u32, Names> = BTreeMap::new();
        for (_, second) in &survey.seconds {
            shared
                .entry(second.entry.cluster())
                .or_insert(Names(Vec::new()));
        }
        if shared.is_empty() {
            return Ok(shared);
        }
        for &(dir, _) in &survey.dirs {
            for found in self.scan(dir)? {
                if let Some(names) = shared.get_mut(&found.entry.cluster()) {
                    names.0.push((dir, found));
                }
            }
        }
        Ok(shared)
    }

    /// Only a cut rename of a directory leaves ".." naming another parent,
    /// and then that parent held one of its names.
    fn check_parents(
        &self,
        survey: &mut Survey,
        shared: &BTreeMap<u32, Names>,
    ) -> Result<(), FatError> {
        for (&(dir, parent), &stored) in survey.dirs.iter().zip(&survey.dotdots).skip(1) {
            if stored == self.dotdot_value(parent) {
                continue;
            }
            let explained = shared
                .get(&dir)
                .is_some_and(|names| names.0.iter().any(|(h, _)| self.dotdot_value(*h) == stored));
            if !explained {
                return Err(FatError::Corrupt("\"..\" names another directory"));
            }
            survey.parents.push((dir, parent));
            survey.report.fixed_parents += 1;
        }
        Ok(())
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
        for &(dir, parent) in &survey.parents {
            self.set_dotdot(dir, parent)?;
        }
        for slots in &survey.stale {
            self.delete_slots(slots)?;
        }
        for found in &survey.marked {
            self.patch_slot(found.slot(), |raw| raw[OFF_TENTHS] = 0)?;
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
