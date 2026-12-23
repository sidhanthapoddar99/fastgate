//! What a run or a gate leaves at its start, one file for each worktree. The file goes when the
//! report is kept, so one that stands names a newer run whose verdict no report holds: it was
//! killed, it ended before its log opened, or it still runs. A project with one that still runs is
//! in use, also when the run is not in the queue.

use crate::{Area, Home, ProjectId};
use fastgate_base::process::Identity;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const READ_LIMIT: usize = 64 << 10;
/// The folder of a project's logs that holds its runs, and what each leaves at its start.
const RUNS: &str = "logs";
const PREFIX: &str = "started-";

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Started {
    /// `run` or `gate`. `None` when a power cut tore the file.
    pub command: Option<String>,
    pub started_ms: u64,
    /// The process that runs it, by its ID and its birth.
    process: Option<(u32, u64)>,
    /// How it ended, when it lived to say so.
    pub exit_code: Option<u8>,
    /// The code of its first error.
    pub code: Option<String>,
}

impl Started {
    pub fn now(command: &str) -> Self {
        Self {
            command: Some(command.to_owned()),
            started_ms: fastgate_base::time::now_ms(),
            process: birth(Identity::this().ok()),
            ..Self::default()
        }
    }

    pub fn ended(self, started_ms: i64, exit: u8, code: Option<String>) -> Self {
        Self {
            started_ms: u64::try_from(started_ms).unwrap_or_default(),
            exit_code: Some(exit),
            code,
            ..self
        }
    }

    /// Writes this down as the newest run. It only informs `fastgate last`, so a file that cannot
    /// be written stops no run.
    pub fn keep(&self, home: &Home, project: &ProjectId, worktree: &Path) {
        if let Ok((project, _)) = home.project_dir(Area::Logs, project) {
            let _ = self.write(&project.join(RUNS), worktree);
        }
    }

    /// The start of another run that began later stays, because that run is the newer one.
    fn write(&self, directory: &Path, worktree: &Path) -> fastgate_diag::Result<()> {
        let later = |other: &Self| !other.mine() && other.started_ms > self.started_ms;
        if newest(directory, worktree).is_some_and(|other| later(&other)) {
            return Ok(());
        }
        let _made = crate::entry_dir(directory)?;
        let bytes = serde_json::to_vec(self).expect("a start serializes");
        fastgate_base::fs::atomic::write_unflushed(&path(directory, worktree), &bytes)
    }

    pub fn runs(&self) -> bool {
        self.exit_code.is_none()
            && self
                .process
                .is_some_and(|named| birth(Identity::of(named.0).ok().flatten()) == Some(named))
    }

    fn mine(&self) -> bool {
        self.process
            .is_some_and(|(pid, _)| pid == std::process::id())
    }
}

/// The newest run in `worktree` that no report in `directory` tells of. A file that a power cut
/// tore still says that a run started, and when.
pub fn newest(directory: &Path, worktree: &Path) -> Option<Started> {
    read(&path(directory, worktree))
}

fn read(path: &Path) -> Option<Started> {
    let bytes = fastgate_base::fs::regular::read(path, READ_LIMIT).ok()??;
    serde_json::from_slice(&bytes).ok().or_else(|| {
        let changed = path.metadata().ok()?.modified().ok()?;
        Some(Started {
            started_ms: fastgate_base::time::millis(changed.duration_since(UNIX_EPOCH).ok()?),
            ..Started::default()
        })
    })
}

/// Whether a run or a gate that left its start in `logs`, a project's folder in the log area, still
/// runs. Two at once in one worktree leave one start, that of the newer.
pub fn any_runs(logs: &Path) -> io::Result<bool> {
    let runs = match std::fs::read_dir(logs.join(RUNS)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        runs => runs?,
    };
    for entry in runs {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(PREFIX)
            && read(&entry.path()).is_some_and(|started| started.runs())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn birth(process: Option<Identity>) -> Option<(u32, u64)> {
    process.map(|it| (it.pid, it.birth.number()))
}

/// This process kept its report in `directory`. The start of another run stays.
pub fn reported(directory: &Path, worktree: &Path) {
    if newest(directory, worktree).is_some_and(|started| started.mine()) {
        let _ = std::fs::remove_file(path(directory, worktree));
    }
}

fn path(directory: &Path, worktree: &Path) -> PathBuf {
    let name = Sha256::digest(worktree.as_os_str().as_encoded_bytes());
    directory.join(format!(
        "{PREFIX}{}.json",
        fastgate_base::hex::encode(&name[..8])
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_that_ends_leaves_the_start_of_one_that_began_later() {
        let temp = tempfile::tempdir().unwrap();
        let (logs, worktree) = (temp.path().join("logs"), Path::new("/worktree"));
        let mine = Started::now("run");
        let other = |started_ms| Started {
            process: Some((0, 0)),
            started_ms,
            ..Started::now("gate")
        };
        let later = other(mine.started_ms + 1);
        later.write(&logs, worktree).unwrap();
        mine.write(&logs, worktree).unwrap();
        reported(&logs, worktree);
        let newest_command = || newest(&logs, worktree).and_then(|started| started.command);
        assert_eq!(newest_command().as_deref(), Some("gate"));

        std::fs::remove_file(path(&logs, worktree)).unwrap();
        other(mine.started_ms - 1).write(&logs, worktree).unwrap();
        mine.write(&logs, worktree).unwrap();
        assert_eq!(newest_command().as_deref(), Some("run"));
        assert!(newest(&logs, Path::new("/sibling")).is_none());
        reported(&logs, worktree);
        assert!(newest_command().is_none());
    }
}
