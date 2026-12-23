//! What each target of a running run does now, in one small file per run. It lies with the run
//! folders in RAM, so a run that writes it often writes nothing to disk, and a reader of the queue
//! finds it by the run's ID. A run that cannot have one only shows less.

use super::Store;
use crate::machine::temp;
use fastgate_base::RunId;
use fastgate_base::fs::regular;
use fastgate_base::progress::Target;
use std::io;
use std::path::{Path, PathBuf};

const PREFIX: &str = ".targets-";
/// The name of the file while it is written, before it takes its place.
const FRESH: &str = ".new";
/// The most bytes a reader takes: some thousands of targets.
const MOST: usize = 1 << 20;

/// The file of one run, removed when the run lets it go.
#[derive(Debug)]
pub struct Board {
    path: PathBuf,
    /// Let go after the file, which is removed first.
    folder: temp::QueueFolder,
}

impl Board {
    /// Replaces the whole file at once, so a reader never sees half of it.
    pub fn write(&self, targets: &[Target]) -> io::Result<()> {
        let fresh = fresh(&self.path);
        let text = serde_json::to_vec(targets)?;
        match std::fs::write(&fresh, &text) {
            Err(why) if why.kind() == io::ErrorKind::NotFound => {
                self.folder.again()?;
                std::fs::write(&fresh, &text)?;
            }
            written => written?,
        }
        std::fs::rename(&fresh, &self.path)
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn fresh(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(FRESH);
    name.into()
}

impl Store {
    /// The file for `run`, which holds a lease of this queue. Nothing is written yet.
    pub fn board(&self, run: &RunId) -> io::Result<Board> {
        let folder = temp::QueueFolder::open(self.root_id())?;
        match self.sweep_boards(folder.path()) {
            Err(why) if why.kind() != io::ErrorKind::NotFound => return Err(why),
            _ => {}
        }
        Ok(Board {
            path: folder.path().join(format!("{PREFIX}{run}")),
            folder,
        })
    }

    /// Removes what killed runs left: a file whose run has no lease any more.
    fn sweep_boards(&self, root: &Path) -> io::Result<()> {
        for entry in std::fs::read_dir(root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(run) = name.to_str().and_then(|n| n.strip_prefix(PREFIX)) else {
                continue;
            };
            let run = RunId::new(run.strip_suffix(FRESH).unwrap_or(run));
            let gone = run.is_ok_and(|run| !self.lease_path(&run).exists());
            if gone {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Ok(())
    }

    /// What the targets of `runs` do now, in their order. `None` for a run that says nothing: one
    /// of an earlier fastgate, or one whose file cannot be read.
    pub(crate) fn boards<'a>(
        &self,
        runs: impl Iterator<Item = &'a RunId>,
    ) -> Vec<Option<Vec<Target>>> {
        let root = temp::existing_root(self.root_id()).ok();
        runs.map(|run| read(&root.as_ref()?.join(format!("{PREFIX}{run}"))))
            .collect()
    }
}

fn read(path: &Path) -> Option<Vec<Target>> {
    let bytes = regular::read(path, MOST).ok()??;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
