//! The files that differ from HEAD, listed by one git process that runs beside its caller.

use super::{Repo, run};
use fastgate_base::{launch, started::asking};
use std::path::PathBuf;
use std::process::{Child, Stdio};

/// One listed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Differs {
    pub path: PathBuf,
    /// Whether Git knows the file. It does of a deleted one too.
    pub tracked: bool,
}

/// A started listing. [`Uncommitted::files`] waits for it.
pub struct Uncommitted {
    git: Child,
    top: PathBuf,
}

impl Repo {
    /// Starts to list the uncommitted files, the untracked ones that are not ignored included. It
    /// takes no lock and leaves the index as it is, so it never disturbs another git command.
    pub fn uncommitted(&self) -> fastgate_diag::Result<Uncommitted> {
        let mut command = run::command(&self.top)?;
        if let Some(index) = &self.index {
            command.env("GIT_INDEX_FILE", index);
        }
        command
            .args(["--no-optional-locks", "status", "--porcelain=v1", "-z"])
            .args(["--no-renames", "--untracked-files=all"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let git = asking(|| launch::spawn(&mut command))
            .map_err(|e| run::fail(&fastgate_diag::codes::git::GIT_FAILED, e.to_string()))?;
        Ok(Uncommitted {
            git,
            top: self.top.clone(),
        })
    }
}

impl Uncommitted {
    /// The listed files, or `None` when git could not list them.
    pub fn files(self) -> Option<Vec<Differs>> {
        let out = self.git.wait_with_output().ok()?;
        let listed = run::nul_paths(&out.stdout).ok()?;
        // Each entry is two letters of state, a space and the path.
        let file = |entry: &String| {
            Some(Differs {
                path: self.top.join(entry.get(3..)?),
                tracked: !entry.starts_with("??"),
            })
        };
        out.status
            .success()
            .then(|| listed.iter().filter_map(file).collect())
    }
}
