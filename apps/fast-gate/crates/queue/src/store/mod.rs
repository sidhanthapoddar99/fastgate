//! The queue's files under `queue/` in the home. Format 1 lives in `queue/v1/`:
//!
//! ```text
//! admit.lock          one admission at a time, machine-wide
//! tickets/<run>.json  a waiting run, locked by the process that waits
//! leases/<run>.json   a running run, locked through a descriptor its whole process tree inherits
//! retired/<run>.json  a lease whose process tree has exited, kept a week for `tree::state`
//! holds/<name>.json   `run-<run>` or `project-<id>`: a hold `fast-gate queue hold` placed
//! cancel/<run>.json   a waiting run `fast-gate queue cancel` named
//! peaks/<project>/<target>.json  the measured peaks of recent runs
//! ```
//!
//! A ticket or a lease is alive exactly while its file is locked. The kernel drops a lock when the
//! last process holding the file open exits, so a killed run frees its share with no clean-up step,
//! and a reused process ID can never keep it alive.

mod cpu;
mod entries;
mod files;
mod marks;

pub use entries::{Liveness, Scan, liveness};
pub use files::{LeaseFile, TicketFile};
pub use marks::{Holds, Mark};

use crate::model::RunId;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_home::{Area, Home};
use std::fs::File;
use std::path::{Path, PathBuf};

/// The folder of format 1 inside `queue/`. A change that cannot be made by adding fields goes in
/// a new folder beside it, and the version that makes it also writes here while any version that
/// reads only this one is supported.
pub const GENERATION: &str = "v1";

const DIRS: [&str; 6] = ["tickets", "leases", "retired", "holds", "cancel", "peaks"];

/// The queue's folder in one home.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// The queue in `home`, its folders created.
    pub fn open(home: &Home) -> fast_gate_diag::Result<Self> {
        Self::at(&home.path(Area::Queue).join(GENERATION))
    }

    /// The queue at `root`, its folders created: for tests, and for a home opened elsewhere.
    pub fn at(root: &Path) -> fast_gate_diag::Result<Self> {
        for dir in DIRS {
            let path = root.join(dir);
            std::fs::create_dir_all(&path).map_err(|e| io(&path, "created", &e))?;
        }
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn dir(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// Where `run`'s lease is, whether or not it exists.
    pub fn lease_path(&self, run: &RunId) -> PathBuf {
        self.dir("leases").join(format!("{run}.json"))
    }

    /// Whether `run` waits, runs, or is not in the queue.
    pub fn state(&self, run: &RunId) -> fast_gate_diag::Result<Option<RunState>> {
        if liveness(&self.lease_path(run))? == Liveness::Alive {
            return Ok(Some(RunState::Running));
        }
        let ticket = self.dir("tickets").join(format!("{run}.json"));
        Ok((liveness(&ticket)? == Liveness::Alive).then_some(RunState::Waiting))
    }

    /// Takes the machine-wide admission lock, waiting for it. Every change to tickets and leases
    /// happens under it; reading does not need it.
    pub fn admission(&self) -> fast_gate_diag::Result<Admission> {
        let path = self.root.join("admit.lock");
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| io(&path, "opened", &e))?;
        file.lock().map_err(|e| io(&path, "locked", &e))?;
        Ok(Admission { _file: file })
    }
}

/// Where a run is in the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunState {
    Waiting,
    Running,
}

/// Proof that the admission lock is held. Dropping it releases the lock.
#[derive(Debug)]
pub struct Admission {
    _file: File,
}

pub(crate) fn io(path: &Path, verb: &str, e: &std::io::Error) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::QUEUE_IO,
        format!("{} could not be {verb}: {e}", path.display()),
    ))
}
