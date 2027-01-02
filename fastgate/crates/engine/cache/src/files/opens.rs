//! Which files a check tool opens. A key holds the content of those and only the name of every
//! other one: the tool looks for names wherever an import may lead, and an edit to a file of
//! another kind cannot change what it finds.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// The files that one tool opens, and the installed packages that it reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Opens {
    /// Whether it may open any file, so each counts by its content.
    pub every: bool,
    /// The endings of its file kinds, in lower case and without the dot.
    pub endings: &'static [&'static str],
    /// Names that it opens in any folder.
    pub names: &'static [&'static str],
    pub node: bool,
    pub python: bool,
    /// Exact project paths for one scoped target. The inventory, whose order
    /// decides the digest, probes this set once per listed file.
    pub within: Option<HashSet<PathBuf>>,
    /// The tool cannot discover more names beyond its operands and separately stamped settings.
    pub only_operands: bool,
}

impl Opens {
    /// Whether the file at `path`, relative to the checkout's top, counts by its content.
    pub(crate) fn holds(&self, path: &Path) -> bool {
        if self.every {
            return true;
        }
        if let Some(files) = &self.within
            && files.contains(path)
        {
            return true;
        }
        if self.endings.is_empty() && self.names.is_empty() {
            return false;
        }
        let ending = path.extension().and_then(|ending| ending.to_str());
        let name = path.file_name().and_then(|name| name.to_str());
        let any =
            |known: &[&str], text: &str| known.iter().any(|one| one.eq_ignore_ascii_case(text));
        ending.is_some_and(|ending| any(self.endings, ending))
            || name.is_some_and(|name| any(self.names, name))
    }
}
