//! Where the run graph of a project lies. A graph belongs to a place: the Git folder that all
//! worktrees share, and the project's path in the repository. So every worktree meets in one graph,
//! and a second clone has its own, also when a config gives both the same project ID.

use crate::home::{Home, entry_dir};
use crate::layout::Area;
use crate::project::{ProjectId, readable, repository_of};
use fastgate_base::fs::{atomic, io_fault, regular};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The file in a graph's folder that says whose it is. The graph's own files begin with a digit.
const NOTE: &str = "place.json";
/// More bytes than a note with the longest paths has.
const LONGEST_NOTE: usize = 64 << 10;
/// How old the time of the last use may be. A run then writes it once a day, and not each time.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Where a project lies.
#[derive(Debug, Clone, Copy)]
pub struct Place<'a> {
    pub project: &'a ProjectId,
    /// Canonical, as every worktree of the repository names it.
    pub common_git_dir: &'a Path,
    /// The project's path in the repository, empty at its top.
    pub prefix: &'a str,
}

/// What the note says.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Note {
    /// The project ID of the newest run. A config can change it, and the graph stays.
    project: String,
    /// `None` for a path that is no text.
    git_dir: Option<String>,
    prefix: String,
}

impl Place<'_> {
    /// The graph's folder, whether or not it is there.
    pub fn folder(&self, home: &Home) -> PathBuf {
        home.path(Area::RunGraphs).join(self.folder_name())
    }

    /// The name of the project's own folder, so that a person finds it, and 32 hex digits of a hash
    /// of the place, so that no two places meet.
    fn folder_name(&self) -> String {
        let prefix = self.prefix.trim_end_matches('/');
        let git_dir = self.common_git_dir.as_os_str().as_encoded_bytes();
        let mut hash = Sha256::new();
        hash.update((git_dir.len() as u64).to_le_bytes());
        hash.update(git_dir);
        hash.update(prefix);
        let own = match prefix.rsplit('/').next() {
            Some(own) if !own.is_empty() => readable(own.as_ref()),
            _ => readable(repository_of(self.common_git_dir)),
        };
        let hash = fastgate_base::hex::encode(&hash.finalize()[..16]);
        format!("{}-{hash}", own.to_ascii_lowercase())
    }

    /// Makes the folder for a first result, and says in it whose it is and that it is in use.
    pub fn make(&self, home: &Home) -> fastgate_diag::Result<PathBuf> {
        let folder = self.folder(home);
        let _made = entry_dir(&home.path(Area::RunGraphs))?;
        let _made = entry_dir(&folder)?;
        let path = folder.join(NOTE);
        let note = Note {
            project: self.project.to_string(),
            git_dir: self.common_git_dir.to_str().map(str::to_owned),
            prefix: self.prefix.trim_end_matches('/').to_owned(),
        };
        let (kept, used) = read(&path);
        let is_recent = |at: SystemTime| at.elapsed().is_ok_and(|age| age < DAY);
        if kept.as_ref() != Some(&note) || !used.is_some_and(is_recent) {
            let text = serde_json::to_vec(&note)
                .map_err(|e| io_fault(&path, "written", &io::Error::other(e)))?;
            // Lost in a power cut, it is written again by the next run.
            let written = atomic::write_unflushed(&path, &text);
            // A full disk may take no new time of the last use, and the graph is used all the same.
            if kept.as_ref() != Some(&note) {
                written?;
            }
        }
        Ok(folder)
    }
}

/// The note at `path` and when it was written. What can not be read is no note.
fn read(path: &Path) -> (Option<Note>, Option<SystemTime>) {
    let text = regular::read(path, LONGEST_NOTE).ok().flatten();
    let note = text.and_then(|text| serde_json::from_slice(&text).ok());
    let written = path.symlink_metadata().and_then(|meta| meta.modified());
    (note, written.ok())
}

/// The folder of a graph that is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub folder: PathBuf,
    /// The project whose run used it last. `None` when nothing says so.
    pub project: Option<ProjectId>,
    /// When a run used it last, to the day.
    pub used: Option<SystemTime>,
    git_dir: Option<PathBuf>,
}

impl Kept {
    /// What the graph in `folder` says now.
    fn of(folder: PathBuf) -> Self {
        let (note, written) = read(&folder.join(NOTE));
        let made = || folder.symlink_metadata().and_then(|it| it.modified()).ok();
        Self {
            project: note
                .as_ref()
                .and_then(|it| ProjectId::explicit(&it.project).ok()),
            used: written.or_else(made),
            git_dir: note.and_then(|it| it.git_dir).map(PathBuf::from),
            folder,
        }
    }

    /// The same graph as it is now, because a run may have used it since it was listed.
    pub fn again(&self) -> Self {
        Self::of(self.folder.clone())
    }

    /// Whether its repository is there no more. One that can not be looked at may be there.
    pub fn is_gone(&self) -> bool {
        let gone = |dir: &PathBuf| dir.try_exists().is_ok_and(|there| !there);
        self.git_dir.as_ref().is_some_and(gone)
    }
}

/// How the name of a folder begins that a removal has moved aside.
pub const ASIDE: &str = ".removed-";

/// The folder of every graph in the home, by name, but for those that were moved aside.
pub fn all(home: &Home) -> io::Result<Vec<Kept>> {
    let mut found = Vec::new();
    for folder in entries(home)? {
        let is_aside = |name: &str| name.starts_with(ASIDE);
        let name = folder.file_name().and_then(|name| name.to_str());
        if name.is_some_and(is_aside) || !folder.is_dir() {
            continue;
        }
        found.push(Kept::of(folder));
    }
    Ok(found)
}

/// The folders that a removal has moved aside and not deleted yet.
pub fn aside(home: &Home) -> io::Result<Vec<PathBuf>> {
    let mut all = entries(home)?;
    all.retain(|path| {
        let name = path.file_name().and_then(|name| name.to_str());
        name.is_some_and(|name| name.starts_with(ASIDE))
    });
    Ok(all)
}

fn entries(home: &Home) -> io::Result<Vec<PathBuf>> {
    let all = match std::fs::read_dir(home.path(Area::RunGraphs)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        all => all?,
    };
    let mut paths = all
        .map(|entry| entry.map(|it| it.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.sort();
    Ok(paths)
}

#[cfg(test)]
mod tests;
