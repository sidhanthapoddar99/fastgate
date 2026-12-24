//! Per-project suggestions from recorded work. An unchanged gate never refreshes this data.

mod cache;
mod detect;
mod source;
pub mod track;

pub use crate::timings::insights::CurrentRun;
pub use detect::{Insight, Most, UnitKind, Wins, most_wins, to_do, wins};

use fastgate_store::{Home, ProjectId};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    time::{Duration, Instant},
};

/// The cold scan stays off cached verdicts and gives back control quickly after a real run.
const READ_BUDGET: Duration = Duration::from_millis(175);

#[derive(Clone, Default, Debug, Deserialize, Serialize)]
pub struct Snapshot {
    pub read_at_ms: u64,
    pub suggestions: Vec<Insight>,
    /// Only suggestions new or materially worse since the last published snapshot.
    pub new_or_worse: Vec<Insight>,
}

/// Measurements already available to the settled invocation. Callers must use exact grant pairs.
#[derive(Default)]
pub struct Observation<'a> {
    pub current: Vec<CurrentRun<'a>>,
    pub gate: Option<GateSample>,
    pub native_units: Vec<NativeUnit>,
    pub memory: Vec<MemorySample>,
    pub configured: Configured,
}

/// What the project's config says of its test targets now, also of one that did not run this time.
#[derive(Clone, Debug, Default)]
pub struct Configured {
    /// Every target with a database whose server is known.
    pub databases: Vec<Database>,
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

/// The server that gives a target's cases their databases.
#[derive(Clone, Debug)]
pub struct Database {
    pub target: String,
    /// The image, as the project's config names it.
    pub image: String,
    /// What a server of the image answers to `SELECT version()`.
    pub version: String,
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

/// Recompute after executed work. Contention and unreadable evidence leave the last snapshot alone.
/// The caller hands the snapshot to the write that keeps its command, which follows what it held.
pub fn refresh(home: &Home, project: &ProjectId, observation: Observation<'_>) -> Option<Snapshot> {
    cache::refresh(home, project, observation, Instant::now() + READ_BUDGET)
}

/// A one-shot, read-only view for a project without a cached snapshot. It reads only checkpointed
/// timings, so opening status never creates SQLite side files or falsely records a notice.
pub fn preview(home: &Path, project: &ProjectId) -> io::Result<Option<Snapshot>> {
    let deadline = Instant::now() + READ_BUDGET;
    let evidence = source::history(
        home,
        project,
        &cache::Observations::default(),
        &[],
        deadline,
        true,
    )
    .map_err(|why| io::Error::other(why.cause.clone()))?;
    if evidence.targets.is_empty() && evidence.gates.is_empty() {
        return Ok(None);
    }
    let suggestions = cache::suggestions(&evidence);
    Ok(Some(Snapshot {
        read_at_ms: fastgate_base::time::now_ms(),
        suggestions,
        new_or_worse: Vec::new(),
    }))
}

/// Sets the status of one of `project`'s suggestions in the home's store, as a person chose it
/// with the version `fastgate`. `None` when no suggestion has the id given.
pub fn set_status(
    home: &Home,
    project: &ProjectId,
    named: track::Named<'_>,
    status: track::Status,
    fastgate: &str,
) -> fastgate_diag::Result<Option<track::Tracked>> {
    let mut store = crate::store::Store::open(home)?;
    let now = fastgate_base::time::now_ms();
    track::set_in(&mut store, project.as_str(), named, status, (now, fastgate))
}

/// Read one saved snapshot without opening the timing store or writing anything.
pub fn read(home: &Path, project: &ProjectId) -> io::Result<Option<Snapshot>> {
    cache::read(home, project)
}

/// List saved per-project snapshots, including projects whose timing rows are no longer recent.
pub fn read_projects(home: &Path) -> io::Result<Vec<(String, Snapshot)>> {
    cache::read_projects(home)
}

#[cfg(test)]
mod tests;
