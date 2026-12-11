//! The variables a calling git hook sets, checked against the checkout fastgate selected from.
//!
//! A commit hook runs with `GIT_INDEX_FILE` naming the index being committed, and sometimes with
//! `GIT_DIR` and `GIT_WORK_TREE`. When they name the selected checkout, the hook's index is the
//! truth about the commit, so it is read. When they name another checkout, or a place that cannot be
//! tied to this one, nothing is read, because the changes would be another tree's.

use crate::git::run::fail;
use fastgate_diag::codes;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The values this process inherited, and the folder a relative one is taken from, as git takes it.
#[derive(Debug, Clone, Default)]
pub struct Inherited {
    pub git_dir: Option<OsString>,
    pub work_tree: Option<OsString>,
    pub index_file: Option<OsString>,
    pub cwd: Option<PathBuf>,
}

impl Inherited {
    pub fn from_process() -> Self {
        Self {
            git_dir: std::env::var_os("GIT_DIR"),
            work_tree: std::env::var_os("GIT_WORK_TREE"),
            index_file: std::env::var_os("GIT_INDEX_FILE"),
            cwd: std::env::current_dir().ok(),
        }
    }

    /// The index to read: the inherited one when it lives in this checkout's git directory, else
    /// the checkout's own. An inherited value that names anything else is FG3006.
    pub fn index_for(&self, top: &Path, git_dir: &Path) -> fastgate_diag::Result<Option<PathBuf>> {
        if let Some(value) = &self.git_dir
            && !same(self.place(value).as_deref(), git_dir)
        {
            return Err(foreign("GIT_DIR", value, git_dir));
        }
        if let Some(value) = &self.work_tree
            && !same(self.place(value).as_deref(), top)
        {
            return Err(foreign("GIT_WORK_TREE", value, top));
        }
        let Some(value) = &self.index_file else {
            return Ok(None);
        };
        // git reads a relative index from the top level, wherever the hook runs; a plain
        // `git commit` gives its hooks `.git/index`.
        let file = place(value, Some(top));
        let owned = file.as_deref().and_then(|f| {
            let dir = fastgate_base::path::canonical(f.parent()?).ok()?;
            let name = f.file_name()?;
            (dir == fastgate_base::path::canonical(git_dir).ok()?).then(|| dir.join(name))
        });
        owned
            .map(Some)
            .ok_or_else(|| foreign("GIT_INDEX_FILE", value, git_dir))
    }

    /// A value as a path: absolute as it is, relative from the inherited working folder, as git
    /// reads `GIT_DIR` and `GIT_WORK_TREE`.
    fn place(&self, value: &OsString) -> Option<PathBuf> {
        place(value, self.cwd.as_deref())
    }
}

/// A value as a path: absolute as it is, relative from `base`. An empty value is no path.
fn place(value: &OsString, base: Option<&Path>) -> Option<PathBuf> {
    let path = Path::new(value);
    if path.as_os_str().is_empty() {
        None
    } else if path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        base.map(|b| b.join(path))
    }
}

/// Both paths exist and are one folder. A path that cannot be resolved is not the same.
fn same(a: Option<&Path>, b: &Path) -> bool {
    match (
        a.map(fastgate_base::path::canonical),
        fastgate_base::path::canonical(b),
    ) {
        (Some(Ok(a)), Ok(b)) => a == b,
        _ => false,
    }
}

fn foreign(var: &str, value: &OsString, ours: &Path) -> Box<fastgate_diag::Diagnostic> {
    fail(
        &codes::git::FOREIGN_CHECKOUT,
        format!(
            "`{var}` is `{}`, which is not this checkout's ({}), so the changes would be another tree's",
            Path::new(value).display(),
            ours.display()
        ),
    )
}
