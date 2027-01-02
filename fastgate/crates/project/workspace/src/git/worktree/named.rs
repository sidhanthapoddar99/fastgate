//! The worktree of this repository that a name means.

use super::Worktree;
use crate::git::run::fail;
use fastgate_diag::codes;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

impl Worktree {
    /// The folder of the one worktree of `from`'s repository that has the branch `name` checked
    /// out or whose path ends in `name`. A name that fits none is FG3010 and one that fits several
    /// is FG3009; both list the worktrees.
    pub fn named(from: &Path, name: &str) -> fastgate_diag::Result<PathBuf> {
        let listed = Self::list(from)?;
        let reference = format!("refs/heads/{name}");
        let by_folder = ending_in(&listed, name);
        let fits: Vec<&Self> = listed
            .iter()
            .filter(|w| w.branch.as_deref() == Some(&reference) || by_folder.contains(w))
            .collect();
        match fits.as_slice() {
            [one] => top(name, one),
            [] => Err(fail(
                &codes::git::UNKNOWN_TARGET,
                format!(
                    "no worktree has the branch or the folder name `{name}`; there are: {}",
                    shown(listed.iter().filter(|w| !w.bare))
                ),
            )),
            several => Err(fail(
                &codes::git::AMBIGUOUS_TARGET,
                format!(
                    "`{name}` fits {} worktrees: {}; name one by its folder with `--dir`",
                    several.len(),
                    shown(several.iter().copied())
                ),
            )),
        }
    }
}

/// Each worktree's folder and branch, in Git's order.
fn shown<'a>(worktrees: impl Iterator<Item = &'a Worktree>) -> String {
    let each = worktrees.map(|w| {
        let branch = w.branch.as_deref().unwrap_or("no branch");
        let branch = branch.strip_prefix("refs/heads/").unwrap_or(branch);
        format!("{} ({branch})", w.path.display())
    });
    each.collect::<Vec<_>>().join(", ")
}

/// The worktrees whose recorded path ends in the parts of `name`, as Git's own worktree commands
/// match a name: `slot-1` and `slots/slot-1` both name `/repo/slots/slot-1`.
fn ending_in<'a>(listed: &'a [Worktree], name: &str) -> Vec<&'a Worktree> {
    let tail = Path::new(name);
    let plain = tail
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    if name.is_empty() || !plain {
        return Vec::new();
    }
    listed
        .iter()
        .filter(|w| !w.bare && w.path.ends_with(tail))
        .collect()
}

/// A listed worktree's folder, canonical and absolute.
fn top(name: &str, worktree: &Worktree) -> fastgate_diag::Result<PathBuf> {
    fastgate_base::path::canonical(&worktree.path).map_err(|e| match e.kind() {
        ErrorKind::NotFound => fail(
            &codes::git::UNKNOWN_TARGET,
            format!(
                "`{name}` is the worktree listed at {}, but its folder is gone; \
                 `git worktree prune` removes it from the list",
                worktree.path.display()
            ),
        ),
        _ => fail(
            &codes::git::GIT_FAILED,
            format!(
                "could not resolve the folder {}: {e}",
                worktree.path.display()
            ),
        ),
    })
}
