//! Per-project suggestions from recorded work. A run or gate only leaves its numbers, with [`note`].
//! The suggestions are worked out when somebody asks: [`refresh`] keeps them, and a [`View`] does not.

mod cache;
mod detect;
mod look;
mod source;
pub mod track;
mod view;

pub use detect::{Insight, Most, UnitKind, Wins, most_wins, to_do, wins};
pub use view::{Current, ReadConfig, View, checkout};

use fastgate_store::{Home, ProjectId};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::Path};

#[derive(Clone, Default, Debug, Deserialize, Serialize)]
pub struct Snapshot {
    /// The end of the newest command that it knows.
    pub read_at_ms: u64,
    pub suggestions: Vec<Insight>,
    /// Only suggestions new or materially worse since the look before it.
    pub new_or_worse: Vec<Insight>,
}

/// What the end of a run or gate knows and the store does not keep. Callers must use exact grant
/// pairs.
#[derive(Debug, Default)]
pub struct Observation {
    pub gate: Option<GateSample>,
    pub native_units: Vec<NativeUnit>,
    pub memory: Vec<MemorySample>,
}

impl Observation {
    fn is_empty(&self) -> bool {
        self.gate.is_none() && self.native_units.is_empty() && self.memory.is_empty()
    }
}

/// What the project's config says of its test targets now, also of one that did not run this time.
#[derive(Clone, Debug, Default)]
pub struct Configured {
    /// The settings of each target, by its name.
    pub targets: BTreeMap<String, TargetSettings>,
}

/// The settings of a target that a suggestion can ask to change.
#[derive(Clone, Debug, Default)]
pub struct TargetSettings {
    /// The limit of the whole target. `None` when the project did not write it itself.
    pub timeout: Option<TimeLimit>,
    /// The same for one test.
    pub budget: Option<TimeLimit>,
    /// It runs only when somebody asks for it by name.
    pub opt_in: bool,
}

/// A time limit that the project wrote.
#[derive(Clone, Debug)]
pub struct TimeLimit {
    pub ms: u64,
    /// The file and line that say it.
    pub place: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GateSample {
    pub wall_ms: u64,
    pub targets: Vec<(String, u64)>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NativeUnit {
    pub name: String,
    pub kind: UnitKind,
    pub wall_ms: u64,
}

/// A settled receipt's numbers, safe to send through the private report channel.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemorySample {
    pub target: String,
    pub kind: UnitKind,
    pub peak_bytes: u64,
    pub grant_bytes: u64,
    tmpdir_peak_bytes: Option<u64>,
    tmpdir_limit_bytes: Option<u64>,
    scratch_peak_bytes: Option<u64>,
    scratch_limit_bytes: Option<u64>,
    shmem_peak_bytes: Option<u64>,
}

/// What a finished unit's launcher measured, copied by the caller from the launcher's receipt. It
/// holds numbers only, so nothing else the receipt carries, such as its warnings, reaches a sample.
#[derive(Clone, Debug, Default)]
pub struct Receipt {
    /// The peak its own slice measured; `None` without a slice of its own.
    pub peak_bytes: Option<u64>,
    /// Processes still in the slice after the grace, which were stopped.
    pub left: usize,
    /// A hard memory limit or a max event cut the run short, so its peak understates its need.
    pub memory_censored: bool,
    /// The temporary roots' peaks and limits, only when every root was measured.
    pub temp: Option<TempPeaks>,
    /// Shared memory's peak, even when a temporary root went unmeasured.
    pub shmem_peak_bytes: Option<u64>,
}

/// Peaks and limits of a run's temporary roots, in bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct TempPeaks {
    pub tmpdir_peak_bytes: u64,
    pub tmpdir_limit_bytes: u64,
    pub scratch_peak_bytes: u64,
    pub scratch_limit_bytes: u64,
}

impl MemorySample {
    /// Copy only measured values. An incompletely measured temporary root has no recorded peak.
    pub fn from_receipt(
        target: impl Into<String>,
        kind: UnitKind,
        grant_bytes: u64,
        receipt: &Receipt,
    ) -> Option<Self> {
        let peak_bytes = receipt.peak_bytes?;
        if receipt.left != 0 || grant_bytes == 0 || peak_bytes == 0 || receipt.memory_censored {
            return None;
        }
        let temp = receipt.temp.as_ref();
        Some(Self {
            target: target.into(),
            kind,
            peak_bytes,
            grant_bytes,
            tmpdir_peak_bytes: temp.map(|t| t.tmpdir_peak_bytes),
            tmpdir_limit_bytes: temp.map(|t| t.tmpdir_limit_bytes),
            scratch_peak_bytes: temp.map(|t| t.scratch_peak_bytes),
            scratch_limit_bytes: temp.map(|t| t.scratch_limit_bytes),
            shmem_peak_bytes: receipt.shmem_peak_bytes,
        })
    }
}

/// Keeps what the end of a run or gate knows for the next look. It reads no history. While another
/// command writes here, the numbers of this one are left out, because nothing waits for advice.
pub fn note(home: &Home, project: &ProjectId, seen: Observation) {
    if seen.is_empty() {
        return;
    }
    if let Some(mut held) = cache::Held::take(home, project) {
        let now = fastgate_base::time::now_ms();
        held.saved.observations.insert(seen, now);
        held.write();
    }
}

/// Works out the suggestions when a run or gate has ended since the last look, keeps them and
/// moves the history that [`track`] reads. `None` when no look was due, or when the evidence cannot
/// be read, which leaves the last look alone.
pub fn refresh(home: &Home, project: &ProjectId, configured: Configured) -> Option<Snapshot> {
    look::refresh(home, project, configured)
}

/// Keeps the findings that a look at `project`'s recorded runs `held`, each after the newest of
/// those runs. A finding rests on many days, so one that this look misses has ended. Nothing is
/// written when the runs were looked at before.
pub fn found(
    home: &Home,
    project: &ProjectId,
    held: Vec<track::Held>,
) -> fastgate_diag::Result<()> {
    let reader = crate::timings::open_reader_within(home.root(), look::LOCKED)?;
    let Some(reader) = reader else { return Ok(()) };
    let Some(newest) = look::Newest::find(&reader, project.as_str(), 0)? else {
        return Ok(());
    };
    drop(reader);
    let refresh = track::Refresh {
        runs: track::FIXED_AFTER,
        ..newest.refresh()
    };
    let mut store = crate::store::Store::open(home)?;
    store.batch(|tx| track::found(tx, project.as_str(), held, &refresh))
}

/// Sets the status of one of `project`'s entries in the home's store, as a person chose it. `None`
/// when no entry has the id given.
pub fn set_status(
    home: &Home,
    project: &ProjectId,
    named: track::Named<'_>,
    choice: track::Choice<'_>,
) -> fastgate_diag::Result<Option<track::Tracked>> {
    let mut store = crate::store::Store::open(home)?;
    track::set_in(&mut store, project.as_str(), named, choice)
}

/// What the last look of [`refresh`] found, without opening the store or writing anything.
pub fn read(home: &Path, project: &ProjectId) -> io::Result<Option<Snapshot>> {
    Ok(cache::load(home, project)?.and_then(cache::Saved::looked))
}

#[cfg(test)]
mod tests;
