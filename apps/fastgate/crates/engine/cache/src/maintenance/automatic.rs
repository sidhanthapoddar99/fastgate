//! A foreground run gives maintenance a small, shared budget after it publishes its result.

use super::{Dirs, Policy, Queue, QueueIdle, projects, prune_project};
use crate::probe;
use fastgate_base::fs::flock::FileLock;
use fastgate_store::{Area, Home, ProjectId};
use std::fs::{File, TryLockError};
use std::io::{self, Write};
use std::time::{Duration, Instant, SystemTime};

const BUDGET: Duration = Duration::from_millis(75);
const COOLDOWN: Duration = Duration::from_secs(60 * 60);
const STAMP: &str = ".automatic-prune";

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Preview,
    Apply,
    Automatic(Instant),
}

impl Mode {
    pub(super) fn applies(self) -> bool {
        !matches!(self, Self::Preview)
    }

    pub(super) fn measures(self) -> bool {
        !matches!(self, Self::Automatic(_))
    }

    pub(super) fn checkpoint(self) -> io::Result<()> {
        if let Self::Automatic(until) = self {
            probe::remaining(until)?;
        }
        Ok(())
    }
}

pub fn prune_automatically(
    home: &Home,
    project: &ProjectId,
    idle: QueueIdle,
    policy: impl FnOnce() -> io::Result<Policy> + Send + 'static,
    before_prune: impl FnOnce(Instant, SystemTime) -> io::Result<()>,
    after_passes: impl FnOnce(u64, Instant, SystemTime) -> io::Result<()>,
) -> io::Result<()> {
    let until = Instant::now() + BUDGET;
    let now = SystemTime::now();
    let result = (|| {
        // Segment pressure can build over many publishing gates within one prune interval.
        before_prune(until, now)?;
        probe::remaining(until)?;
        let dirs = project_dirs(home, project)?;
        let Some(_permit) = permit(&dirs, now)? else {
            return Ok(());
        };
        let policy = probe::within(until, policy)??;
        prune_project(
            &dirs,
            Queue {
                path: &home.path(Area::Queue),
                idle,
            },
            project.as_str(),
            policy,
            Mode::Automatic(until),
            now,
            |bytes| after_passes(bytes, until, now),
        )?;
        Ok::<(), io::Error>(())
    })();
    match result {
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(()),
        other => other,
    }
}

fn project_dirs(home: &Home, project: &ProjectId) -> io::Result<Dirs> {
    let mut dirs = projects(home, Some(project))?
        .remove(project.as_str())
        .unwrap_or_default();
    if dirs.runs.is_none() {
        let (path, _) = home
            .project_dir(Area::Runs, project)
            .map_err(io::Error::other)?;
        dirs.runs = super::Folder::open(&path)?;
    }
    Ok(dirs)
}

fn permit(dirs: &Dirs, now: SystemTime) -> io::Result<Option<FileLock>> {
    let Some(dir) = &dirs.runs else {
        return Ok(None);
    };
    let file = dir.control_file(STAMP)?;
    let lock = match FileLock::try_exclusive(file) {
        Ok(lock) => lock,
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(error)) => return Err(error),
    };
    if !stamp(lock.file(), now)? {
        return Ok(None);
    }
    Ok(Some(lock))
}

fn stamp(mut file: &File, now: SystemTime) -> io::Result<bool> {
    let metadata = file.metadata()?;
    if metadata.len() != 0 {
        if cooling_down(metadata.modified()?, now) {
            return Ok(false);
        }
    } else {
        file.write_all(b"1")?;
    }
    // Keep the cooldown even when the available budget only allowed part of the sweep.
    file.set_modified(now)?;
    Ok(true)
}

fn cooling_down(last: SystemTime, now: SystemTime) -> bool {
    !now.duration_since(last).is_ok_and(|age| age >= COOLDOWN)
}
