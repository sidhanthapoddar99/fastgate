//! Per-project suggestions from recorded work. An unchanged gate never refreshes this data.

mod cache;
mod detect;
mod source;
pub mod speculation;

pub use detect::{Insight, UnitKind};
pub use fastgate_store::timings::insights::CurrentRun;

use fastgate_queue::launch::Finished;
use fastgate_store::{Home, ProjectId};
use serde::{Deserialize, Serialize};
use std::{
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

impl MemorySample {
    /// Copy only measured values. An incompletely measured temporary root has no recorded peak.
    pub fn from_finished(
        target: impl Into<String>,
        kind: UnitKind,
        grant_bytes: u64,
        receipt: &Finished,
    ) -> Option<Self> {
        let peak_bytes = receipt.measured?.peak;
        if receipt.left != 0 || grant_bytes == 0 || peak_bytes == 0 || receipt.memory_censored() {
            return None;
        }
        let temp = receipt
            .temp
            .as_ref()
            .filter(|usage| !usage.has_unmeasured_root());
        Some(Self {
            target: target.into(),
            kind,
            peak_bytes,
            grant_bytes,
            tmpdir_peak_bytes: temp.map(|t| t.tmpdir_peak_bytes),
            tmpdir_limit_bytes: temp.map(|t| t.tmpdir_limit_bytes),
            scratch_peak_bytes: temp.map(|t| t.scratch_peak_bytes),
            scratch_limit_bytes: temp.map(|t| t.scratch_limit_bytes),
            shmem_peak_bytes: receipt.temp.as_ref().and_then(|t| t.shmem_peak_bytes),
        })
    }
}

/// Recompute after executed work. Contention and unreadable evidence leave the last snapshot alone.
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
