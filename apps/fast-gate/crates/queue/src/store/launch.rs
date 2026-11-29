//! A lease's launch record, `leases/<run>.run`: how far the run's command has got, and the slice,
//! scope or process group it runs in. A cancel reads it to reach the command and nothing else, and
//! liveness reads it to follow the run's slice. It changes only under the admission lock.

use super::open::read_small;
use super::{Admission, Store, io};
use crate::model::{FORMAT, RunId};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How far a run's command has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    /// The lease is granted; the command has not been started.
    Admitted,
    /// The command is being started in its scope.
    Launching,
    /// The command has started.
    Running,
    /// The command has exited; the run's leftovers are being stopped.
    Ended,
    /// A stage a later version wrote. Read as `Launching`: the command may run.
    #[serde(other)]
    Unknown,
}

/// The launch record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchRecord {
    pub format: u32,
    pub stage: Stage,
    /// The run's slice, its unit name, and its cgroup folder.
    #[serde(default)]
    pub slice: Option<String>,
    #[serde(default)]
    pub slice_dir: Option<PathBuf>,
    /// The scope the command runs in.
    #[serde(default)]
    pub scope: Option<String>,
    /// Without systemd: the command's process group leader, and its start time.
    #[serde(default)]
    pub group: Option<(u32, u64)>,
}

impl LaunchRecord {
    pub fn admitted() -> Self {
        Self {
            format: FORMAT,
            stage: Stage::Admitted,
            slice: None,
            slice_dir: None,
            scope: None,
            group: None,
        }
    }

    /// Whether the run's slice still holds a process.
    pub fn populated(&self) -> bool {
        self.slice_dir.as_deref().is_some_and(populated)
    }
}

/// Whether the cgroup at `dir` or any cgroup below it holds a process. A cgroup that is gone holds
/// none.
pub fn populated(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("cgroup.events"))
        .is_ok_and(|t| t.lines().any(|l| l.trim() == "populated 1"))
}

impl Store {
    /// Where `run`'s launch record is.
    pub(crate) fn launch_path(&self, run: &RunId) -> PathBuf {
        self.dir("leases").join(format!("{run}.run"))
    }

    /// `run`'s launch record. `None` when there is none, or it cannot be read: then nothing is
    /// known about where the command runs.
    pub fn launch_record(&self, run: &RunId) -> Option<LaunchRecord> {
        let bytes = read_small(&self.launch_path(run)).ok()??;
        serde_json::from_slice(&bytes).ok()
    }

    /// The launch record of the lease file at `lease`.
    pub(crate) fn launch_of(&self, lease: &Path) -> Option<LaunchRecord> {
        let run = RunId::new(lease.file_stem()?.to_str()?).ok()?;
        self.launch_record(&run)
    }

    /// Writes `run`'s launch record, under the admission lock.
    pub(crate) fn write_launch(
        &self,
        _: &Admission,
        run: &RunId,
        record: &LaunchRecord,
    ) -> fast_gate_diag::Result<()> {
        let path = self.launch_path(run);
        let tmp = self.dir("leases").join(format!(".launch-{run}"));
        let bytes = serde_json::to_vec(record).map_err(|e| io(&path, "written", &e.into()))?;
        std::fs::write(&tmp, bytes).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))
    }

    /// Moves `run` to `stage` under the admission lock, keeping the rest of its record.
    pub(crate) fn set_stage(
        &self,
        a: &Admission,
        run: &RunId,
        stage: Stage,
    ) -> fast_gate_diag::Result<()> {
        let mut record = self
            .launch_record(run)
            .unwrap_or_else(LaunchRecord::admitted);
        record.stage = stage;
        self.write_launch(a, run, &record)
    }
}
