//! Which checkout a folder is in, read from the files Git keeps there, so naming it starts no Git
//! process.

use super::run;
use fastgate_base::fs::regular;
use std::fmt;
use std::path::{Path, PathBuf};

/// A checkout as a person tells it from the others: its folder's name and its branch.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Place {
    pub folder: String,
    /// `None` outside Git, at a detached HEAD, and when `HEAD` cannot be read.
    pub branch: Option<String>,
}

impl Place {
    /// The checkout that holds `root`, or `root` itself outside Git.
    pub fn of(root: &Path) -> Self {
        let top = top(root);
        let folder = top.as_deref().unwrap_or(root);
        Self {
            folder: folder.file_name().map_or_else(
                || folder.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            ),
            branch: top.as_deref().and_then(branch),
        }
    }
}

/// `slot-3 (main)`, or the folder alone when it has no branch.
impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.branch {
            Some(branch) => write!(f, "{} ({branch})", self.folder),
            None => f.write_str(&self.folder),
        }
    }
}

/// The nearest folder at `root` or above it that holds a `.git` file or folder.
pub fn top(root: &Path) -> Option<PathBuf> {
    let root = fastgate_base::path::canonical(root).unwrap_or_else(|_| root.to_path_buf());
    checkout_top(&root).map(Path::to_path_buf)
}

/// Walk the given path as spelled. A dangling link is not an existing Git marker.
/// Config discovery has a stricter boundary and stops even at a broken link.
pub fn checkout_top(start: &Path) -> Option<&Path> {
    start.ancestors().find(|dir| dir.join(".git").exists())
}

/// The branch `HEAD` names. A linked worktree's `.git` is a file that says where its `HEAD` is.
fn branch(top: &Path) -> Option<String> {
    let mark = top.join(".git");
    let git_dir = match mark.is_dir() {
        true => mark,
        false => top.join(text(&mark)?.trim().strip_prefix("gitdir:")?.trim()),
    };
    let head = text(&git_dir.join("HEAD"))?;
    let branch = head.trim().strip_prefix("ref: refs/heads/")?;
    // A repository that keeps its refs in a table leaves this name in the file.
    (branch != ".invalid").then(|| branch.to_owned())
}

fn text(path: &Path) -> Option<String> {
    String::from_utf8(regular::read(path, 1 << 16).ok()??).ok()
}

/// The variables of this process that name the repository of `from`, for a process that moves to
/// `to`: a Git hook sets them, and they would point Git at the hook's repository there. None when
/// both folders are in one checkout, whose index a hook may still mean.
pub fn left_behind(from: &Path, to: &Path) -> fastgate_diag::Result<Vec<String>> {
    let set = |name: &str| std::env::var_os(name).is_some();
    let named = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"];
    if !named.into_iter().any(set) || top(from) == top(to) {
        return Ok(Vec::new());
    }
    let vars = run::repository_vars()?;
    Ok(vars.filter(|name| set(name)).map(str::to_owned).collect())
}
