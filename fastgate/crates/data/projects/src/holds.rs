//! What each entry of the home holds of one project. The sizes, the removal and the tests read it,
//! and an entry that is added to the home does not compile until it is said here.

use fastgate_store::{Area, CacheShare, Home, ProjectId};
use serde::Serialize;
use std::io;
use std::path::{Path, PathBuf};

/// How an entry of the home belongs to projects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holds {
    /// Each project has its own folder in it.
    Folders,
    /// A database whose rows name their project.
    Rows,
    /// Nothing that names one project, for this reason.
    Shared(&'static str),
}

pub(crate) const fn holds(area: Area) -> Holds {
    match area {
        Area::Cache | Area::Runs | Area::Logs | Area::Queue | Area::Removed => Holds::Folders,
        Area::Store | Area::Vulnerabilities => Holds::Rows,
        Area::Config => Holds::Shared("the settings of this machine"),
        Area::Tui => Holds::Shared("the live view's own settings"),
        // It can name a project. The view writes it again, and drops a project that is gone.
        Area::LastPage => Holds::Shared("where the live view was left"),
        Area::Update => Holds::Shared("the last look for a release"),
        Area::Cleanup => Holds::Shared("the last look for builds that nobody needs"),
        Area::Tools => Holds::Shared("tools by their version, for every project"),
        Area::Db => Holds::Shared("test databases by their server, which `fastgate db gc` ends"),
        Area::Resources => {
            Holds::Shared("services that still run, and a project with one is active")
        }
        Area::Reports => Holds::Shared("drafts about fastgate that wait for a person"),
    }
}

/// The folder an entry keeps for `project`, whether or not it is there.
pub(crate) fn folder(home: &Home, area: Area, project: &ProjectId) -> PathBuf {
    let dir = home.path(area);
    match area {
        // The queue has its own names, and only what its runs measured is a project's. Its records
        // of the runs that ended are the machine's, and it drops them after a week.
        Area::Queue => fastgate_queue::history::of_project(&dir, project.as_str()),
        _ => dir.join(project.folder_name()),
    }
}

/// The entries that keep a folder for each project, without the one a removal moves them to.
pub(crate) fn areas() -> impl Iterator<Item = Area> {
    let own = |area: &Area| holds(*area) == Holds::Folders && *area != Area::Removed;
    Area::ALL.into_iter().filter(own)
}

/// What a project takes on the disk. A part that could not be measured is unknown, never zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Bytes {
    /// Run logs and records, and what its runs measured.
    pub logs: Option<u64>,
    /// Kept passes of tests.
    pub passes: Option<u64>,
    /// Builds, findings and what else its tools keep in the home.
    pub builds: Option<u64>,
    /// What a removal that was stopped has left to delete.
    pub removed: Option<u64>,
}

impl Bytes {
    pub(crate) fn of(home: &Home, project: &ProjectId) -> Self {
        let cache = folder(home, Area::Cache, project);
        let passes = taken(&cache.join(CacheShare::Results.name()));
        let of_logs = areas().filter(|area| *area != Area::Cache);
        let mut logs = of_logs.map(|area| taken(&folder(home, area, project)));
        Self {
            logs: logs.try_fold(0u64, |sum, bytes| Some(sum.saturating_add(bytes?))),
            // Whatever is no pass counts here, also what a newer fastgate keeps beside them.
            builds: taken(&cache)
                .zip(passes)
                .map(|(all, passes)| all.saturating_sub(passes)),
            passes,
            removed: taken(&folder(home, Area::Removed, project)),
        }
    }

    /// All of it, `None` when a part is unknown.
    pub fn total(&self) -> Option<u64> {
        [self.logs, self.passes, self.builds, self.removed]
            .into_iter()
            .try_fold(0u64, |sum, part| Some(sum.saturating_add(part?)))
    }
}

/// What the tree at `path` takes, nothing when it is not there, and `None` when it can not be read.
fn taken(path: &Path) -> Option<u64> {
    match fastgate_base::fs::size::allocated(path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(0),
        Err(_) => None,
    }
}
