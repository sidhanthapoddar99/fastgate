//! Removing a project. Its folders in the home are first moved into a folder of their own, so no
//! part of it can be used any more, then its rows go, and the moved folders are deleted last. The
//! moved folder stands for the removal: as long as it is there, the removal has not ended, and the
//! next one finishes it. A removal takes only what was there when it began, also one that is finished
//! later.

use crate::busy::Queue;
use crate::graphs;
use crate::holds;
use crate::list::{self, Project};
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

/// What became of one project.
#[derive(Debug, PartialEq, Eq)]
pub enum Removed {
    Whole,
    /// The time was up. The next removal finishes it.
    Begun,
    /// It stays, for this reason.
    Not(String),
}

/// The removals that were stopped before their end, and are finished now.
#[derive(Debug, Default)]
pub struct Stopped {
    pub finished: Vec<String>,
    /// Those that could not be finished, by their project.
    pub failed: Vec<(String, Diagnostic)>,
    /// The time was up before all of them were finished.
    pub more: bool,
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

    /// Finishes every removal that was stopped: deletes what it had moved and the rows of before it
    /// began. It moves nothing, so what has come since stays, and so does what it had not moved yet.
    pub fn finish_stopped(&self, until: Option<Instant>) -> Result<Stopped> {
        let mut stopped = Stopped::default();
        for project in self.home.projects_in(Area::Removed)? {
            let ended = Store::open(self.home).and_then(|store| self.end(store, &project, until));
            match ended {
                Ok(true) => stopped.finished.push(project.to_string()),
                Ok(false) => stopped.more = true,
                Err(fault) => stopped.failed.push((project.to_string(), *fault)),
            }
        }
        stopped.more |= !self.delete_unnamed(until)?;
        Ok(stopped)
    }

    /// Removes everything of `project` from the home, or says why it has to stay.
    pub fn remove(&self, project: &ProjectId, until: Option<Instant>) -> Result<Removed> {
        let used = || Ok::<_, Box<Diagnostic>>(Queue::now(self.home)?.uses(self.home, project));
        if let Some(why) = used()? {
            return Ok(Removed::Not(why));
        }
        let store = self.begin(project)?;
        // Asked again directly before the folders are moved, so a run that begins now is hardly
        // ever missed. One that is missed loses its log and stores no pass.
        if let Some(why) = used()? {
            self.delete_moved(project, None)?;
            return Ok(Removed::Not(why));
        }
        Ok(match self.take(store, project, until)? {
            true => Removed::Whole,
            false => Removed::Begun,
        })
    }

    /// Leaves the folder that says that the removal began, and gives the store that the rows go
    /// from. The store is asked first, so a project that it can not let go stays whole.
    pub(crate) fn begin(&self, project: &ProjectId) -> Result<Store> {
        let mut store = Store::open(self.home)?;
        projects::removable(&mut store)?;
        let _ = self.home.project_dir(Area::Removed, project)?;
        let claim = self.moved(project).join(PROJECT_ID_FILE);
        // One that was stopped earlier begins anew, so runs since then are part of it.
        let now = fs::File::options().append(true).open(&claim);
        now.and_then(|file| file.set_modified(SystemTime::now()))
            .map_err(|e| io_fault(&claim, "changed", &e))?;
        Ok(store)
    }

    /// Says whether all of it is gone.
    pub(crate) fn take(
        &self,
        store: Store,
        project: &ProjectId,
        until: Option<Instant>,
    ) -> Result<bool> {
        for area in holds::areas() {
            self.move_out(area, project)?;
        }
        self.end(store, project, until)
    }

    /// The part of a removal that comes after the folders are moved.
    fn end(&self, mut store: Store, project: &ProjectId, until: Option<Instant>) -> Result<bool> {
        let dir = self.moved(project);
        // A link would lead the deletion out of the home.
        let _ = entry_dir(&dir)?;
        let began = began(self.home, project).ok_or_else(|| {
            let why = format!("{} does not say when it began", dir.display());
            Diagnostic::error(&code::PROJECT_LEFT, why).boxed()
        })?;
        if !projects::take(&mut store, project.as_str(), began, until)? {
            return Ok(false);
        }
        fastgate_vulnerabilities::forget(self.home, project.as_str(), began)
            .map_err(|why| Diagnostic::error(&code::PROJECT_LEFT, why).boxed())?;
        self.delete_moved(project, until)
    }

    /// Where the folders of `project` are moved to.
    fn moved(&self, project: &ProjectId) -> PathBuf {
        holds::folder(self.home, Area::Removed, project)
    }

    fn move_out(&self, area: Area, project: &ProjectId) -> Result<()> {
        let folders = holds::folders(self.home, area, project);
        let folders = folders.map_err(|e| io_fault(&self.home.path(area), "listed", &e))?;
        for from in folders {
            if area != Area::RunGraphs {
                self.move_folder(area, project, &from)?;
                continue;
            }
            let moved = graphs::while_still(&from, || self.move_folder(area, project, &from));
            let moved = moved.map_err(|e| io_fault(&from, "locked", &e))?;
            let busy = || io::Error::from(io::ErrorKind::WouldBlock);
            moved.unwrap_or_else(|| Err(io_fault(&from, "moved", &busy())))?;
        }
        Ok(())
    }

    fn move_folder(&self, area: Area, project: &ProjectId, from: &Path) -> Result<()> {
        let dir = self.moved(project);
        // An earlier removal that was stopped can have left one.
        let names = (0..).map(|n| dir.join(format!("{}-{n}", area.name())));
        let moved = move_to(from, names).or_else(|e| match e.kind() {
            // The entry lies on another disk, so it is moved aside there. Deleted where it is and
            // stopped halfway, it could keep a pass and lose the failure that cancels it.
            io::ErrorKind::CrossesDevices => move_aside(from),
            _ => Err(e),
        });
        match moved {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other.map(drop).map_err(|e| io_fault(from, "moved", &e)),
        }
    }

    /// Deletes what was moved, and last the folder that says a removal began.
    fn delete_moved(&self, project: &ProjectId, until: Option<Instant>) -> Result<bool> {
        let dir = self.moved(project);
        let aside = holds::left_aside(self.home, project);
        for entry in aside.map_err(|e| io_fault(&dir, "finished", &e))? {
            if !delete(&entry, until)? {
                return Ok(false);
            }
        }
        for entry in entries(&dir)? {
            let is_claim = entry
                .file_name()
                .is_some_and(|name| name == PROJECT_ID_FILE);
            if !is_claim && !delete(&entry, until)? {
                return Ok(false);
            }
        }
        delete(&dir, None)
    }

    /// Deletes what a removal left that was stopped while it deleted the last folder.
    fn delete_unnamed(&self, until: Option<Instant>) -> Result<bool> {
        let dir = self.home.path(Area::Removed);
        let named = self.home.projects_in(Area::Removed)?;
        let named: Vec<PathBuf> = named.iter().map(|project| self.moved(project)).collect();
        for entry in entries(&dir)? {
            let is_ours = named.contains(&entry) || entry == dir.join(LOCK);
            if !is_ours && !delete(&entry, until)? {
                return Ok(false);
            }
        }
        Ok(true)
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

/// Moves a folder in one step to a name beside it that nobody looks for.
pub(crate) fn move_aside(from: &Path) -> io::Result<PathBuf> {
    move_to(from, (0..).map_while(|n| holds::aside(from, n)))
}

/// Moves a folder in one step to the first of these places that is free, and says which that is.
fn move_to(from: &Path, mut places: impl Iterator<Item = PathBuf>) -> io::Result<PathBuf> {
    match places.find(|to| to.symlink_metadata().is_err()) {
        Some(to) => fs::rename(from, &to).map(|()| to),
        None => Err(io::ErrorKind::AlreadyExists.into()),
    }
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>> {
    let paths = |entries: fs::ReadDir| entries.map(|entry| entry.map(|it| it.path())).collect();
    match fs::read_dir(dir).and_then(paths) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        other => other.map_err(|e| io_fault(dir, "listed", &e)),
    }
}

/// Deletes all of it, or as much as it can until then, and says whether all of it is gone.
pub(crate) fn delete(path: &Path, until: Option<Instant>) -> Result<bool> {
    let deleted = match until {
        Some(until) => erase::whole_until(path, until),
        None => erase::whole(path).map(|()| true),
    };
    deleted.map_err(|e| {
        let why = format!("{} could not be deleted: {e}", path.display());
        Diagnostic::error(&code::PROJECT_LEFT, why).boxed()
    })
}

/// What the daily removal did.
#[derive(Debug, Default)]
pub struct Swept {
    pub removed: Vec<String>,
    /// How many run graphs went that nobody needs, beside those of these projects.
    pub graphs: usize,
    /// How many run graphs were begun anew, because they held far more than their newest results.
    pub anew: usize,
    /// What went wrong, each with its project.
    pub failed: Vec<String>,
    /// The time was up before all of them were gone.
    pub more: bool,
}

/// Removes the temporary projects whose last run is more than seven days old, and the run graphs that
/// nobody needs, and begins those anew that hold far too much. It stops at `until`.
pub fn sweep(home: &Home, now_ms: i64, until: Instant) -> Swept {
    let mut swept = Swept::default();
    // A store that can not be read is for the run itself to say.
    if matches!(timings::open_reader(home), Ok(Some(_)))
        && let Err(fault) = swept.work(home, now_ms, until)
    {
        swept.failed.push(fault.cause);
    }
    swept
}

impl Swept {
    fn work(&mut self, home: &Home, now_ms: i64, until: Instant) -> Result<()> {
        let removal = Removal::start(home)?;
        let stopped = removal.finish_stopped(Some(until))?;
        self.more = stopped.more;
        let is_old = |one: &Project| {
            let last = one.last_use_ms;
            one.temporary && last.is_some_and(|last| last < now_ms - TEMPORARY_FOR_MS)
        };
        let mut all = list::read(home)?;
        all.retain(|one| is_old(one) && one.active.is_none());
        for (project, fault) in stopped.failed {
            all.retain(|one| one.project != project);
            self.failed.push(format!("{project}: {}", fault.cause));
        }
        for one in all {
            self.more |= Instant::now() >= until;
            if self.more {
                break;
            }
            let removed = one.id().map(|id| removal.remove(&id, Some(until)));
            match removed.transpose() {
                Ok(Some(Removed::Whole)) => self.removed.push(one.project),
                Ok(Some(Removed::Begun)) => {
                    self.removed.push(one.project);
                    self.more = true;
                }
                Ok(Some(Removed::Not(_)) | None) => {}
                Err(fault) => self
                    .failed
                    .push(format!("{}: {}", one.project, fault.cause)),
            }
        }
        if !self.more {
            graphs::sweep(home, SystemTime::now(), until, self);
        }
        Ok(())
    }
}
