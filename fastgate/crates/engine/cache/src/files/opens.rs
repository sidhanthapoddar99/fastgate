//! Which files a check tool opens. A key holds the content of those and only the name of every
//! other one: the tool looks for names wherever an import may lead, and an edit to a file of
//! another kind cannot change what it finds.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The files that one tool opens, and the installed packages that it reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Opens {
    /// The endings of its file kinds, in lower case and without the dot.
    pub endings: &'static [&'static str],
    /// Names that it opens in any folder.
    pub names: &'static [&'static str],
    pub node: bool,
    pub python: bool,
    /// The files below some folders and some single files, for a target whose runs read only
    /// those.
    pub within: Option<Within>,
}

impl Opens {
    /// Whether the file at `path`, relative to the checkout's top, counts by its content.
    pub(crate) fn holds(&self, path: &Path) -> bool {
        let ending = path.extension().and_then(|ending| ending.to_str());
        let name = path.file_name().and_then(|name| name.to_str());
        let any =
            |known: &[&str], text: &str| known.iter().any(|one| one.eq_ignore_ascii_case(text));
        ending.is_some_and(|ending| any(self.endings, ending))
            || name.is_some_and(|name| any(self.names, name))
            || self
                .within
                .as_ref()
                .is_some_and(|within| within.holds(path))
    }
}

/// Folders and files of the checkout, relative to its top.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Within {
    folders: Vec<PathBuf>,
    files: BTreeSet<PathBuf>,
}

impl Within {
    /// The folders and files, relative to the project's folder, which lies at `prefix` below the
    /// checkout's top.
    pub(crate) fn new(
        prefix: &str,
        folders: impl IntoIterator<Item = PathBuf>,
        files: impl IntoIterator<Item = PathBuf>,
    ) -> Self {
        let top = |path: PathBuf| Path::new(prefix).join(path);
        Self {
            folders: folders.into_iter().map(top).collect(),
            files: files.into_iter().map(top).collect(),
        }
    }

    fn holds(&self, path: &Path) -> bool {
        self.files.contains(path) || self.folders.iter().any(|folder| path.starts_with(folder))
    }
}
