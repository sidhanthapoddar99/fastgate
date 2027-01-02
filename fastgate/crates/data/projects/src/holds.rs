//! What each entry of the home holds of one project. The sizes, the removal and the tests read it,
//! and an entry that is added to the home does not compile until it is said here.

use fastgate_store::{Area, CacheShare, Home, ProjectId, run_graphs};
use serde::Serialize;
use std::io;
use std::path::{Path, PathBuf};

/// How an entry of the home belongs to projects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holds {
    /// Each project has its own folder in it.
    Folders,
    /// Each place that a project lies in has its own folder, which says whose it is.
    Places,
    /// A database whose rows name their project.
    Rows,
    /// Nothing that names one project, for this reason.
    Shared(&'static str),
}

pub(crate) const fn holds(area: Area) -> Holds {
    match area {
        Area::Cache | Area::Runs | Area::Logs | Area::Queue | Area::Removed | Area::Secrets => {
            Holds::Folders
        }
        Area::RunGraphs => Holds::Places,
        Area::Store | Area::Vulnerabilities => Holds::Rows,
        Area::Config => Holds::Shared("the settings of this machine"),
        Area::Tui => Holds::Shared("the live view's own settings"),
        // It can name a project. The view writes it again, and drops a project that is gone.
        Area::LastPage => Holds::Shared("where the live view was left"),
        Area::Update => Holds::Shared("the last look for a release"),
        Area::Program => Holds::Shared("the newest fastgate that has run here"),
        Area::Cleanup => Holds::Shared("the last look for builds that nobody needs"),
        Area::Tools => Holds::Shared("tools by their version, for every project"),
        Area::Resources => {
            Holds::Shared("services that still run, and a project with one is active")
        }
        Area::Reports => Holds::Shared("drafts about fastgate that wait for a person"),
    }
}

/// The folders an entry keeps for `project`. One that belongs to the project alone may not be there.
pub(crate) fn folders(home: &Home, area: Area, project: &ProjectId) -> io::Result<Vec<PathBuf>> {
    if holds(area) != Holds::Places {
        let mut paths = vec![folder(home, area, project)];
        if area == Area::Cache {
            paths.extend(home.go_temp_of(project)?);
        }
        return Ok(paths);
    }
    let mut all = run_graphs::all(home)?;
    all.retain(|kept| kept.project.as_ref() == Some(project));
    Ok(all.into_iter().map(|kept| kept.folder).collect())
}

/// The one folder an entry keeps for `project`, whether or not it is there.
pub(crate) fn folder(home: &Home, area: Area, project: &ProjectId) -> PathBuf {
    let dir = home.path(area);
    match area {
        // The queue has its own names, and only what its runs measured is a project's. Its records
        // of the runs that ended are the machine's, and it drops them after a week.
        Area::Queue => fastgate_queue::history::of_project(&dir, project.as_str()),
        _ => dir.join(project.folder_name()),
    }
}

/// Where the folder that an entry keeps for `project` is moved to when the entry lies on another disk
/// than the home, so no part of it can be used any more. `at` tells one removal's from another's.
pub(crate) fn aside(folder: &Path, at: u32) -> Option<PathBuf> {
    let name = folder.file_name()?.to_str()?;
    let aside = run_graphs::ASIDE;
    Some(folder.with_file_name(format!("{aside}{name}-{at}")))
}

/// The folders of `project` that were moved aside like that and are not deleted yet.
pub(crate) fn left_aside(home: &Home, project: &ProjectId) -> io::Result<Vec<PathBuf>> {
    // Such a folder of a graph is nobody's any more, whichever removal has left it.
    let mut left = run_graphs::aside(home)?;
    for area in areas().filter(|area| holds(*area) == Holds::Folders) {
        let folder = folder(home, area, project);
        let (Some(entry), Some(name)) = (folder.parent(), folder.file_name()) else {
            continue;
        };
        let all = match std::fs::read_dir(entry) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            all => all?,
        };
        let before = format!("{}{}-", run_graphs::ASIDE, name.to_string_lossy());
        let short = (area == Area::Cache).then(|| {
            let root = home.go_temp_root(project);
            format!(
                "{}{}-",
                run_graphs::ASIDE,
                root.file_name().unwrap().to_string_lossy()
            )
        });
        for one in all {
            let path = one?.path();
            let name = path.file_name().and_then(|name| name.to_str());
            let matches = |prefix: &str| {
                name.and_then(|name| name.strip_prefix(prefix))
                    .is_some_and(|at| at.parse::<u32>().is_ok())
            };
            if matches(&before)
                || (short.as_deref().is_some_and(matches) && Home::owns_go_temp(&path, project)?)
            {
                left.push(path);
            }
        }
    }
    Ok(left)
}

/// The entries that keep folders for each project, without the one a removal moves them to.
pub(crate) fn areas() -> impl Iterator<Item = Area> {
    let has_own = |area| matches!(holds(area), Holds::Folders | Holds::Places);
    let own = move |area: &Area| has_own(*area) && *area != Area::Removed;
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
    /// What each check read, found and gave.
    pub graph: Option<u64>,
    /// What a removal that was stopped has left to delete.
    pub removed: Option<u64>,
}

impl Bytes {
    pub(crate) fn of(home: &Home, project: &ProjectId) -> Self {
        let cache = folder(home, Area::Cache, project);
        let passes = taken(&cache.join(CacheShare::Results.name()));
        let of_logs = areas().filter(|area| *area != Area::Cache && *area != Area::RunGraphs);
        let mut logs = of_logs.map(|area| taken(&folder(home, area, project)));
        Self {
            logs: logs.try_fold(0u64, |sum, bytes| Some(sum.saturating_add(bytes?))),
            // Whatever is no pass counts here, also what a newer fastgate keeps beside them.
            builds: all_taken(folders(home, Area::Cache, project).ok())
                .zip(passes)
                .map(|(all, passes)| all.saturating_sub(passes)),
            passes,
            graph: all_taken(folders(home, Area::RunGraphs, project).ok()),
            removed: left(home, project),
        }
    }

    /// All of it, `None` when a part is unknown.
    pub fn total(&self) -> Option<u64> {
        [
            self.logs,
            self.passes,
            self.builds,
            self.graph,
            self.removed,
        ]
        .into_iter()
        .try_fold(0u64, |sum, part| Some(sum.saturating_add(part?)))
    }
}

/// What a removal of `project` that was stopped has moved and not deleted. Nothing without the folder
/// that says so.
fn left(home: &Home, project: &ProjectId) -> Option<u64> {
    let moved = folder(home, Area::Removed, project);
    if moved.symlink_metadata().is_err() {
        return Some(0);
    }
    let mut all = left_aside(home, project).ok()?;
    all.push(moved);
    all_taken(Some(all))
}

/// What all these trees take, and `None` when they are not known or one can not be read.
pub(crate) fn all_taken(trees: Option<Vec<PathBuf>>) -> Option<u64> {
    let mut trees = trees?.into_iter();
    trees.try_fold(0u64, |sum, path| Some(sum.saturating_add(taken(&path)?)))
}

/// What the tree at `path` takes, nothing when it is not there, and `None` when it can not be read.
fn taken(path: &Path) -> Option<u64> {
    match fastgate_base::fs::size::allocated(path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(0),
        Err(_) => None,
    }
}
