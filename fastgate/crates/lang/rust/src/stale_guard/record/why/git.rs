//! Git's files as every checkout names them, so one cause has one name everywhere.

use fastgate_base::path::lexical;
use fastgate_workspace::git::{checkout_top, git_folders};
use std::path::{Path, PathBuf};

/// The folders where Git keeps the files of one checkout.
pub(super) struct GitFiles(Vec<PathBuf>);

impl GitFiles {
    pub(super) fn of(root: &Path) -> Self {
        let Some(top) = checkout_top(root) else {
            return Self(Vec::new());
        };
        // In a linked worktree `.git` is a file, and a name below it leads to nothing.
        let mut folders = vec![top.join(".git")];
        folders.extend(git_folders(top));
        Self(folders)
    }

    /// What Git calls its file at `path`, such as `logs/HEAD`, without the name of a branch.
    /// `None` for a file that is not Git's.
    pub(super) fn name(&self, path: &Path) -> Option<String> {
        let path = lexical(path);
        let below = self.0.iter().filter_map(|dir| path.strip_prefix(dir).ok());
        let below = below.min_by_key(|rest| rest.components().count())?;
        let mut names = below.iter().map(|name| name.to_string_lossy());
        let first = names.next()?;
        let second = names.next().filter(|_| first == "logs" || first == "refs");
        Some(match second {
            Some(second) => format!("{first}/{second}"),
            None => first.into_owned(),
        })
    }
}
