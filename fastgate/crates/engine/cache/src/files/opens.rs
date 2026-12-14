//! Which files a check tool opens. A key holds the content of those and only the name of every
//! other one: the tool looks for names wherever an import may lead, and an edit to a file of
//! another kind cannot change what it finds.

use std::path::Path;

/// The files that one tool opens, and the installed packages that it reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Opens {
    /// The endings of its file kinds, in lower case and without the dot.
    pub endings: &'static [&'static str],
    /// Names that it opens in any folder.
    pub names: &'static [&'static str],
    pub node: bool,
    pub python: bool,
}

impl Opens {
    pub(crate) fn holds(&self, path: &Path) -> bool {
        let ending = path.extension().and_then(|ending| ending.to_str());
        let name = path.file_name().and_then(|name| name.to_str());
        let any =
            |known: &[&str], text: &str| known.iter().any(|one| one.eq_ignore_ascii_case(text));
        ending.is_some_and(|ending| any(self.endings, ending))
            || name.is_some_and(|name| any(self.names, name))
    }
}
