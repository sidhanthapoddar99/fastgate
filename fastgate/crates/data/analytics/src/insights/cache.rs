//! Publication and discovery of bounded snapshots alongside each project's run records.

use super::{GateSample, Insight, NativeUnit, Observation, Snapshot, UnitKind, detect, source};
use fastgate_base::fs::{atomic, flock::FileLock, regular};
use fastgate_store::{Area, Home, ProjectId, entry_dir};
use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, collections::BTreeMap, fs, io, path::Path, time::Instant};

const DIRECTORY: &str = "insights";
const SNAPSHOT: &str = "v1.json";
/// The file a Windows publisher locks beside the snapshot; nothing reads its bytes.
#[cfg(windows)]
const LOCK: &str = "v1.lock";
// Snapshots contain suggestions and recent observations, never logs or timing rows.
const MAX_SNAPSHOT: usize = 256 << 10;
const MAX_PROJECT_DIRS: usize = 256;
// Bound each detector independently since bytes, time and ratios are different scales.
const MAX_PER_CODE: usize = 4;
const MAX_UNITS: usize = 128;
const MAX_GATES: usize = 4;
const NATIVE_HISTORY: usize = 12;
// Small fluctuations between runs should not repeat the terminal warning.
const GROWTH_PERCENT: u64 = 10;
// Old profiles should not keep emitting resource warnings after they stop running.
const MEMORY_KEEP_MS: u64 = 7 * 24 * 60 * 60 * 1_000;

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Observations {
    pub(super) gates: Vec<GateSample>,
    pub(super) native_units: Vec<NativeHistory>,
    pub(super) memory: Vec<Memory>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct NativeHistory {
    pub(super) name: String,
    pub(super) kind: UnitKind,
    pub(super) wall_ms: Vec<u64>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Memory {
    pub(super) name: String,
    pub(super) kind: UnitKind,
    pub(super) at_ms: u64,
    pub(super) peak_bytes: u64,
    pub(super) grant_bytes: u64,
    pub(super) tmpdir_peak_bytes: Option<u64>,
    pub(super) tmpdir_limit_bytes: Option<u64>,
    pub(super) scratch_peak_bytes: Option<u64>,
    pub(super) scratch_limit_bytes: Option<u64>,
    pub(super) shmem_peak_bytes: Option<u64>,
}

#[derive(Deserialize, Serialize)]
struct Saved {
    project: String,
    snapshot: Snapshot,
    observations: Observations,
}

pub(super) fn refresh(
    home: &Home,
    project: &ProjectId,
    observation: Observation<'_>,
    deadline: Instant,
) -> Option<Snapshot> {
    let dir = project_directory(home, project).ok()?;
    let _lock = FileLock::try_exclusive(publisher_lock(&dir).ok()?).ok()?;
    let path = dir.join(SNAPSHOT);
    let old = match read_saved(&path, &project.folder_name()) {
        // A power cut tore it, and nothing else would ever replace it.
        Err(why) if why.kind() == io::ErrorKind::InvalidData => None,
        read => read.ok()?,
    };
    let snapshot = update(home, project, observation, deadline, old)?;
    if Instant::now() >= deadline {
        return None;
    }
    let bytes = serde_json::to_vec(&snapshot).ok()?;
    if bytes.len() > MAX_SNAPSHOT {
        return None;
    }
    atomic::write_unflushed(&path, &bytes).ok()?;
    Some(snapshot.snapshot)
}

/// The file whose lock keeps two publishers of one project's snapshot apart. Unix locks the
/// snapshot's folder itself. Windows cannot open a folder as a file to lock it, so there the lock
/// is on a file beside the snapshot.
fn publisher_lock(dir: &Path) -> io::Result<fs::File> {
    #[cfg(unix)]
    {
        fs::File::open(dir)
    }
    #[cfg(windows)]
    {
        fastgate_base::fs::flock::open_lock_file(&dir.join(LOCK))
    }
}

fn update(
    home: &Home,
    project: &ProjectId,
    observation: Observation<'_>,
    deadline: Instant,
    old: Option<Saved>,
) -> Option<Saved> {
    let now = fastgate_base::time::now_ms();
    let (previous, mut observations) = old
        .map(|old| (old.snapshot, old.observations))
        .unwrap_or_default();
    let Observation {
        current,
        gate,
        native_units,
        memory,
    } = observation;
    observations.insert(gate, native_units, memory, now);
    let data = source::history(
        home.root(),
        project,
        &observations,
        &current,
        deadline,
        false,
    )
    .ok()?;
    let suggestions = suggestions(&data);
    let new_or_worse = notices(&suggestions, &previous.suggestions);
    Some(Saved {
        project: project.as_str().to_owned(),
        snapshot: Snapshot {
            read_at_ms: now,
            suggestions,
            new_or_worse,
        },
        observations,
    })
}

pub(super) fn suggestions(input: &detect::Input) -> Vec<Insight> {
    let mut groups = BTreeMap::<String, Vec<Insight>>::new();
    for finding in detect::detect(input) {
        groups
            .entry(finding.code.clone())
            .or_default()
            .push(finding);
    }
    let first = groups.remove("FG6917");
    first
        .into_iter()
        .chain(groups.into_values())
        .flat_map(|mut group| {
            group.sort_by_key(|finding| Reverse(finding.strength));
            group.truncate(MAX_PER_CODE);
            group
        })
        .collect()
}

impl Observations {
    fn insert(
        &mut self,
        gate: Option<GateSample>,
        native_units: Vec<NativeUnit>,
        memory: Vec<super::MemorySample>,
        now: u64,
    ) {
        if let Some(gate) = gate.filter(|g| g.targets.len() <= MAX_UNITS) {
            self.gates.insert(0, gate);
            self.gates.truncate(MAX_GATES);
        }
        adopt_units(&mut self.native_units, native_units);
        self.memory
            .retain(|m| now.saturating_sub(m.at_ms) <= MEMORY_KEEP_MS);
        for sample in memory.into_iter().take(MAX_UNITS) {
            let entry = Memory::new(sample, now);
            self.memory
                .retain(|m| m.name != entry.name || m.kind != entry.kind);
            self.memory.insert(0, entry);
        }
        self.memory.truncate(MAX_UNITS);
    }
}

fn adopt_units(known: &mut Vec<NativeHistory>, current: Vec<NativeUnit>) {
    let mut seen = std::collections::BTreeSet::new();
    for unit in current.into_iter().take(MAX_UNITS) {
        if unit.wall_ms == 0 || !seen.insert((unit.name.clone(), unit.kind)) {
            continue;
        }
        let index = known
            .iter()
            .position(|history| history.name == unit.name && history.kind == unit.kind);
        let mut history = index.map_or_else(
            || NativeHistory {
                name: unit.name,
                kind: unit.kind,
                wall_ms: Vec::new(),
            },
            |index| known.remove(index),
        );
        history.wall_ms.insert(0, unit.wall_ms);
        history.wall_ms.truncate(NATIVE_HISTORY);
        known.insert(0, history);
    }
    known.truncate(MAX_UNITS);
}

impl Memory {
    fn new(sample: super::MemorySample, at_ms: u64) -> Self {
        Self {
            name: sample.target,
            kind: sample.kind,
            at_ms,
            peak_bytes: sample.peak_bytes,
            grant_bytes: sample.grant_bytes,
            tmpdir_peak_bytes: sample.tmpdir_peak_bytes,
            tmpdir_limit_bytes: sample.tmpdir_limit_bytes,
            scratch_peak_bytes: sample.scratch_peak_bytes,
            scratch_limit_bytes: sample.scratch_limit_bytes,
            shmem_peak_bytes: sample.shmem_peak_bytes,
        }
    }
}

fn notices(current: &[Insight], previous: &[Insight]) -> Vec<Insight> {
    current
        .iter()
        .filter(|finding| {
            previous
                .iter()
                .find(|old| {
                    (
                        old.code.as_str(),
                        old.target.as_str(),
                        old.kind,
                        old.subject.as_ref(),
                    ) == (
                        finding.code.as_str(),
                        finding.target.as_str(),
                        finding.kind,
                        finding.subject.as_ref(),
                    )
                })
                .is_none_or(|old| worsened(old.strength, finding.strength))
        })
        .cloned()
        .collect()
}

fn worsened(old: u64, new: u64) -> bool {
    let change = new.saturating_sub(old);
    change > 0 && u128::from(change) * 100 >= u128::from(old) * u128::from(GROWTH_PERCENT)
}

pub(super) fn read(home: &Path, project: &ProjectId) -> io::Result<Option<Snapshot>> {
    let folder = project.folder_name();
    let base = Area::Runs.path(home);
    let saved = load_project(&base, &folder)?;
    Ok(saved.map(|r| r.snapshot))
}

pub(super) fn read_projects(home: &Path) -> io::Result<Vec<(String, Snapshot)>> {
    let base = Area::Runs.path(home);
    if !directory(&base)? {
        return Ok(Vec::new());
    }
    let mut saved = Vec::new();
    for (index, entry) in fs::read_dir(&base)?.enumerate() {
        if index >= MAX_PROJECT_DIRS {
            return Err(io::Error::other(
                "insight project scan exceeded its directory budget",
            ));
        }
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        if let Some(name) = entry.file_name().to_str()
            && let Some(project) = load_project(&base, name)?
        {
            saved.push((project.project, project.snapshot));
        }
    }
    saved.sort_by_key(|(project, snapshot)| (Reverse(snapshot.read_at_ms), project.clone()));
    Ok(saved)
}

fn project_directory(
    home: &Home,
    project: &ProjectId,
) -> fastgate_diag::Result<std::path::PathBuf> {
    let (runs, _) = home.project_dir(Area::Runs, project)?;
    let path = runs.join(DIRECTORY);
    let _ = entry_dir(&path)?;
    Ok(path)
}

fn load_project(base: &Path, folder: &str) -> io::Result<Option<Saved>> {
    let project_dir = base.join(folder);
    let dir = project_dir.join(DIRECTORY);
    if !directory(base)? || !directory(&project_dir)? || !directory(&dir)? {
        return Ok(None);
    }
    read_saved(&dir.join(SNAPSHOT), folder)
}

fn directory(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(io::Error::other("an insight path is not a directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn read_saved(path: &Path, folder: &str) -> io::Result<Option<Saved>> {
    let Some(bytes) = regular::read(path, MAX_SNAPSHOT)
        .map_err(|_| io::Error::other("the insight snapshot is not a bounded regular file"))?
    else {
        return Ok(None);
    };
    let saved: Saved = serde_json::from_slice(&bytes)
        .map_err(|why| io::Error::new(io::ErrorKind::InvalidData, why))?;
    let id =
        ProjectId::explicit(&saved.project).map_err(|why| io::Error::other(why.cause.clone()))?;
    if id.folder_name() != folder {
        return Err(io::Error::other(
            "the insight snapshot belongs to another project",
        ));
    }
    Ok(Some(saved))
}

#[cfg(test)]
mod tests;
