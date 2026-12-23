//! Removing a project. Its folders in the home are first moved into a folder of their own, so no
//! part of it can be used any more, then its rows go, and the moved folders are deleted last. The
//! moved folder stands for the removal: as long as it is there, the removal has not ended, and the
//! next one finishes it.

use crate::busy::Queue;
use crate::holds;
use crate::list;
use fastgate_analytics::{Store, projects, timings};
use fastgate_base::fs::flock::{self, FileLock};
use fastgate_base::fs::{erase, io_fault};
use fastgate_diag::{Diagnostic, Result, codes::cli as code};
use fastgate_store::{Area, Home, PROJECT_ID_FILE, ProjectId, entry_dir};
use std::fs::{self, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// How long after its last run a temporary project is removed by itself.
const TEMPORARY_FOR_MS: i64 = 7 * 24 * 60 * 60 * 1000;

const LOCK: &str = ".lock";

/// The one removal that runs in a home. Another one is refused meanwhile.
#[derive(Debug)]
pub struct Removal<'a> {
    home: &'a Home,
    _turn: FileLock,
}

/// A removal that was stopped before its end, and was finished now.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Unfinished {
    pub project: String,
    /// It ran again after the removal began, so what it has by now stays.
    pub ran_again: bool,
}

impl<'a> Removal<'a> {
    pub fn start(home: &'a Home) -> Result<Self> {
        let dir = home.path(Area::Removed);
        let _ = entry_dir(&dir)?;
        let path = dir.join(LOCK);
        let file = flock::open_private_lock(&path, "the lock of removals is not a plain file");
        let turn = file.map(FileLock::try_exclusive);
        let turn = match turn.map_err(|e| io_fault(&path, "opened", &e))? {
            Ok(turn) => turn,
            Err(TryLockError::WouldBlock) => {
                let why = "another command removes projects now".to_owned();
                return Err(Diagnostic::error(&code::PROJECT_ACTIVE, why).boxed());
            }
            Err(TryLockError::Error(e)) => return Err(io_fault(&path, "locked", &e)),
        };
        Ok(Self { home, _turn: turn })
    }

    /// Finishes every removal that was stopped. One whose project ran again since only deletes what
    /// it had moved, because the rest is by now the new project's.
    pub fn finish_stopped(&self) -> Result<Vec<Unfinished>> {
        let stopped = self.home.projects_in(Area::Removed)?;
        let finished = match stopped.is_empty() {
            true => Vec::new(),
            false => self.finish(&stopped, &Queue::now(self.home)?)?,
        };
        self.delete_unnamed()?;
        Ok(finished)
    }

    pub(crate) fn finish(&self, stopped: &[ProjectId], queue: &Queue) -> Result<Vec<Unfinished>> {
        let last_run = last_runs(self.home)?;
        let mut finished = Vec::new();
        for project in stopped {
            let since = last_run(project) > began(self.home, project);
            let ran_again = since || queue.uses(self.home, project).is_some();
            match ran_again {
                true => self.delete_moved(project)?,
                false => self.take(project)?,
            }
            finished.push(Unfinished {
                project: project.to_string(),
                ran_again,
            });
        }
        Ok(finished)
    }

    /// Removes everything of `project` from the home, or says why it has to stay.
    pub fn remove(&self, project: &ProjectId) -> Result<Option<String>> {
        if let Some(why) = Queue::now(self.home)?.uses(self.home, project) {
            return Ok(Some(why));
        }
        self.begin(project)?;
        self.take(project).map(|()| None)
    }

    /// Leaves the folder that says that the removal began.
    pub(crate) fn begin(&self, project: &ProjectId) -> Result<()> {
        let _ = self.home.project_dir(Area::Removed, project)?;
        let claim = self.moved(project).join(PROJECT_ID_FILE);
        // One that was stopped earlier begins anew, so runs since then are part of it.
        let now = fs::File::options().append(true).open(&claim);
        now.and_then(|file| file.set_modified(SystemTime::now()))
            .map_err(|e| io_fault(&claim, "changed", &e))
    }

    pub(crate) fn take(&self, project: &ProjectId) -> Result<()> {
        for area in holds::areas() {
            self.move_out(area, project)?;
        }
        let mut store = Store::open(self.home)?;
        projects::take(&mut store, project.as_str())?;
        fastgate_vulnerabilities::forget(self.home, project.as_str())
            .map_err(|why| Diagnostic::error(&code::PROJECT_LEFT, why).boxed())?;
        self.delete_moved(project)
    }

    /// Where the folders of `project` are moved to.
    fn moved(&self, project: &ProjectId) -> PathBuf {
        holds::folder(self.home, Area::Removed, project)
    }

    fn move_out(&self, area: Area, project: &ProjectId) -> Result<()> {
        let from = holds::folder(self.home, area, project);
        let dir = self.moved(project);
        // An earlier removal can have left one, and the project ran again since.
        let mut names = (0..).map(|n| dir.join(format!("{}-{n}", area.name())));
        let free = names.find(|to| to.symlink_metadata().is_err());
        let moved = free.map_or(Ok(()), |to| fs::rename(&from, to));
        match moved {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            // The entry is a disk of its own, so there it is deleted in place.
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => delete(&from),
            other => other.map_err(|e| io_fault(&from, "moved", &e)),
        }
    }

    /// Deletes what was moved, and last the folder that says a removal began.
    fn delete_moved(&self, project: &ProjectId) -> Result<()> {
        let dir = self.moved(project);
        for entry in entries(&dir)? {
            if entry.file_name().is_none_or(|name| name != PROJECT_ID_FILE) {
                delete(&entry)?;
            }
        }
        delete(&dir)
    }

    /// Deletes what a removal left that was stopped while it deleted the last folder.
    fn delete_unnamed(&self) -> Result<()> {
        let dir = self.home.path(Area::Removed);
        let named = self.home.projects_in(Area::Removed)?;
        let named: Vec<PathBuf> = named.iter().map(|project| self.moved(project)).collect();
        for entry in entries(&dir)? {
            if !named.contains(&entry) && entry != dir.join(LOCK) {
                delete(&entry)?;
            }
        }
        Ok(())
    }
}

/// When a removal of `project` began that has not ended.
pub(crate) fn began(home: &Home, project: &ProjectId) -> Option<i64> {
    let claim = holds::folder(home, Area::Removed, project).join(PROJECT_ID_FILE);
    let at = claim
        .symlink_metadata()
        .and_then(|meta| meta.modified())
        .ok()?;
    let since = at.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

/// When each project's newest kept run started.
fn last_runs(home: &Home) -> Result<impl Fn(&ProjectId) -> Option<i64>> {
    let reader = timings::open_reader(home)?;
    let stored = reader.map(|reader| projects::stored(&reader)).transpose()?;
    let stored = stored.unwrap_or_default();
    Ok(move |project: &ProjectId| stored.get(project.as_str()).and_then(|it| it.last_ms))
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>> {
    let paths = |entries: fs::ReadDir| entries.map(|entry| entry.map(|it| it.path())).collect();
    match fs::read_dir(dir).and_then(paths) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        other => other.map_err(|e| io_fault(dir, "listed", &e)),
    }
}

fn delete(path: &Path) -> Result<()> {
    erase::whole(path).map_err(|e| {
        let why = format!("{} could not be deleted: {e}", path.display());
        Diagnostic::error(&code::PROJECT_LEFT, why).boxed()
    })
}

/// Removes the temporary projects whose last run is more than seven days old, once a day, and gives
/// their names. It stops at `until`, and the next call of the day goes on.
pub fn sweep(home: &Home, now_ms: i64, until: Instant) -> Result<Vec<String>> {
    let reader = timings::open_reader(home)?;
    let done = reader.map(|reader| projects::looked_today(&reader));
    if done.transpose()? != Some(false) {
        return Ok(Vec::new());
    }
    let removal = Removal::start(home)?;
    removal.finish_stopped()?;
    let mut removed = Vec::new();
    for one in list::read(home)? {
        let is_old = (one.last_use_ms).is_some_and(|last| last < now_ms - TEMPORARY_FOR_MS);
        let Some(id) = one
            .id()
            .filter(|_| one.temporary && is_old && one.active.is_none())
        else {
            continue;
        };
        if Instant::now() >= until {
            return Ok(removed);
        }
        if removal.remove(&id)?.is_none() {
            removed.push(one.project);
        }
    }
    projects::note_look(&mut Store::open(home)?)?;
    Ok(removed)
}
