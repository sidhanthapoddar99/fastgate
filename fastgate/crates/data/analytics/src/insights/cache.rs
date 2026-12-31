//! What is saved of each project beside its run records: the suggestions of the last look, and what
//! only the ends of its newest runs could tell. The store keeps everything else that a look reads.

use super::{GateSample, MemorySample, NativeUnit, Observation, Snapshot, UnitKind};
use fastgate_base::fs::{atomic, flock::FileLock, regular};
use fastgate_store::{Area, Home, ProjectId, entry_dir};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::{fs, io};

const DIRECTORY: &str = "insights";
const SNAPSHOT: &str = "v2.json";
/// The file a Windows publisher locks beside the snapshot; nothing reads its bytes.
#[cfg(windows)]
const LOCK: &str = "v2.lock";
// Snapshots contain suggestions and recent observations, never logs or timing rows.
const MAX_SNAPSHOT: usize = 256 << 10;
const MAX_PROJECT_DIRS: usize = 256;
const MAX_UNITS: usize = 128;
const MAX_GATES: usize = 4;
const NATIVE_HISTORY: usize = 12;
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
    at_ms: u64,
    pub(super) sample: MemorySample,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Saved {
    pub(super) project: String,
    /// Read at 0 as long as nobody looked for suggestions.
    pub(super) snapshot: Snapshot,
    pub(super) observations: Observations,
}

impl Saved {
    pub(super) fn new(project: &str) -> Self {
        Self {
            project: project.to_owned(),
            snapshot: Snapshot::default(),
            observations: Observations::default(),
        }
    }

    /// Its suggestions, when somebody has looked for them.
    pub(super) fn looked(self) -> Option<Snapshot> {
        let mut snapshot = self.snapshot;
        let visible = |found: &super::Insight| found.code != super::RETIRED;
        snapshot.suggestions.retain(visible);
        snapshot.new_or_worse.retain(visible);
        (snapshot.read_at_ms > 0).then_some(snapshot)
    }
}

/// What is saved of one project, held against every other command that writes it.
pub(super) struct Held {
    _lock: FileLock,
    path: PathBuf,
    pub(super) saved: Saved,
}

impl Held {
    /// `None` while another command has it, and when it cannot be read.
    pub(super) fn take(home: &Home, project: &ProjectId) -> Option<Self> {
        let dir = project_directory(home, project).ok()?;
        let lock = FileLock::try_exclusive(publisher_lock(&dir).ok()?).ok()?;
        Some(Self {
            _lock: lock,
            path: dir.join(SNAPSHOT),
            saved: known(home.root(), project)?,
        })
    }

    /// Whether it was written. The one before stays when it was not.
    pub(super) fn write(&self) -> bool {
        let bytes = serde_json::to_vec(&self.saved).ok();
        let bytes = bytes.filter(|bytes| bytes.len() <= MAX_SNAPSHOT);
        bytes.is_some_and(|bytes| atomic::write_unflushed(&self.path, &bytes).is_ok())
    }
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

impl Observations {
    pub(super) fn insert(&mut self, seen: Observation, now: u64) {
        if let Some(gate) = seen.gate.filter(|g| g.targets.len() <= MAX_UNITS) {
            self.gates.insert(0, gate);
            self.gates.truncate(MAX_GATES);
        }
        adopt_units(&mut self.native_units, seen.native_units);
        self.memory
            .retain(|m| now.saturating_sub(m.at_ms) <= MEMORY_KEEP_MS);
        for sample in seen.memory.into_iter().take(MAX_UNITS) {
            self.memory
                .retain(|m| m.sample.target != sample.target || m.sample.kind != sample.kind);
            self.memory.insert(0, Memory { at_ms: now, sample });
        }
        self.memory.truncate(MAX_UNITS);
    }

    /// The samples of the last days. A project that stopped running has old ones too.
    pub(super) fn fresh_memory(&self, now: u64) -> impl Iterator<Item = &MemorySample> {
        let fresh = move |m: &&Memory| now.saturating_sub(m.at_ms) <= MEMORY_KEEP_MS;
        self.memory.iter().filter(fresh).map(|m| &m.sample)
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

/// What is saved of the project, or nothing yet. `None` when that cannot be told.
pub(super) fn known(home: &Path, project: &ProjectId) -> Option<Saved> {
    match load(home, project) {
        // A power cut tore it, and nothing else would ever replace it.
        Err(why) if why.kind() == io::ErrorKind::InvalidData => Some(Saved::new(project.as_str())),
        read => Some(read.ok()?.unwrap_or_else(|| Saved::new(project.as_str()))),
    }
}

pub(super) fn load(home: &Path, project: &ProjectId) -> io::Result<Option<Saved>> {
    load_project(&Area::Runs.path(home), &project.folder_name())
}

/// What is saved of every project, also of one whose runs the store no longer keeps.
pub(super) fn load_all(home: &Path) -> io::Result<Vec<Saved>> {
    let base = Area::Runs.path(home);
    if !directory(&base)? {
        return Ok(Vec::new());
    }
    let mut all = Vec::new();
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
        if let Some(name) = entry.file_name().to_str() {
            match load_project(&base, name) {
                // A power cut tore it, and the store still has what it was made from.
                Err(why) if why.kind() == io::ErrorKind::InvalidData => {}
                read => all.extend(read?),
            }
        }
    }
    Ok(all)
}

fn project_directory(home: &Home, project: &ProjectId) -> fastgate_diag::Result<PathBuf> {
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
