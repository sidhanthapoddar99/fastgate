//! What Git ignored in a checkout at one moment, asked once for every view of that moment.

use crate::Unkeyable;
use crate::files::Files;
use crate::files::git::Answer;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

/// What Git ignored in a checkout at one moment, so that several questions about that moment ask
/// Git once.
pub struct Entries {
    pub(in crate::files::ignored) ignored: Vec<Entry>,
    /// Folders without any file that Git does not ignore. No list of files shows that one is there.
    pub(in crate::files::ignored) empty: Vec<String>,
    /// The ignored paths, sorted, so that what lies below a folder is one range.
    sorted: OnceLock<Vec<String>>,
}

#[derive(Clone)]
pub(in crate::files::ignored) struct Entry {
    /// Relative to the checkout's top.
    pub(in crate::files::ignored) path: String,
    pub(in crate::files::ignored) folder: bool,
}

impl Entries {
    fn new(ignored: Vec<Entry>, empty: Vec<String>) -> Self {
        Self {
            ignored,
            empty,
            sorted: OnceLock::new(),
        }
    }

    /// Builds an ignored inventory from `(path, is_folder)` pairs without touching the filesystem.
    pub fn from_paths(entries: impl IntoIterator<Item = (String, bool)>) -> Self {
        let entries = entries.into_iter();
        let ignored = entries.map(|(path, folder)| Entry { path, folder });
        Self::new(ignored.collect(), Vec::new())
    }

    /// Every Git-ignored path relative to the checkout's top, with whether it is a folder.
    pub fn iter(&self) -> impl Iterator<Item = (&str, bool)> {
        self.ignored
            .iter()
            .map(|entry| (entry.path.as_str(), entry.folder))
    }

    /// Whether Git ignores the folder at `path`, or one above it.
    pub fn hide(&self, path: &Path) -> bool {
        let mut folders = self.ignored.iter().filter(|entry| entry.folder);
        folders.any(|entry| path.starts_with(&entry.path))
    }

    /// Whether an ignored path is `folder`, relative to the checkout's top, or lies below it.
    pub(in crate::files::ignored) fn holds(&self, folder: &str) -> bool {
        let sorted = self.sorted.get_or_init(|| {
            let mut sorted: Vec<_> = self
                .ignored
                .iter()
                .map(|entry| entry.path.clone())
                .collect();
            sorted.sort_unstable();
            sorted
        });
        if folder.is_empty() {
            return !sorted.is_empty();
        }
        // Every path that begins with the folder's name lies in one range of the sorted list,
        // also a neighbour such as `a-b` of `a`, which the boundary check leaves out.
        let from = sorted.partition_point(|path| path.as_str() < folder);
        let named = sorted[from..]
            .iter()
            .take_while(|path| path.starts_with(folder));
        named
            .map(|path| &path[folder.len()..])
            .any(|rest| rest.is_empty() || rest.starts_with('/'))
    }
}

impl Files {
    /// Asks Git what it ignores now.
    pub fn ignored_entries(&self, until: Instant) -> Result<Entries, Unkeyable> {
        self.ignored_entries_asked(None, until)
    }

    /// The same, where the look `asked` Git for the project's checkout as it began.
    pub(super) fn ignored_entries_asked(
        &self,
        mut asked: Option<Answer>,
        until: Instant,
    ) -> Result<Entries, Unkeyable> {
        let _timer = fastgate_base::trace::span("cache_ignored_list");
        fastgate_base::trace::record_ignored_inventory();
        #[cfg(test)]
        crate::files::tests::read_on_disk(crate::files::tests::OnDisk::Inventory, &self.root);
        let (mut entries, mut empty) = (Vec::new(), Vec::new());
        for tree in &self.trees {
            let ignored = tree.ignored(&mut asked, until)?;
            let folders = tree.folders.iter().map(|path| tree.prefix.clone() + path);
            empty.extend(folders.filter(|path| {
                let path = path.trim_end_matches('/');
                !self.nested.contains(path) && !self.holds_folder(Path::new(path))
            }));
            for path in ignored {
                let path = tree.prefix.clone() + &path;
                let (path, folder) = match path.strip_suffix('/') {
                    Some(folder) => (folder.to_owned(), true),
                    // A worktree often links its packages to those of another one.
                    None => (path.clone(), self.root.join(&path).is_dir()),
                };
                entries.push(Entry { path, folder });
            }
        }
        Ok(Entries::new(entries, empty))
    }
}

#[cfg(test)]
mod tests {
    use super::Entries;
    use std::path::Path;

    /// The index answers as a walk over every ignored path does.
    #[test]
    fn an_ignored_path_lies_below_a_folder_by_whole_names() {
        let paths = ["a", "a-b/c", "a.c", "ab/x", "b/a/c", "c/d/e", "c/d-e", "d/"];
        let entries = Entries::from_paths(paths.map(|path| (path.to_owned(), false)));
        let slow = |folder: &str| paths.iter().any(|path| Path::new(path).starts_with(folder));
        for folder in [
            "a", "a-b", "a-", "ab", "b", "b/a", "c", "c/d", "c/d/e", "d", "e", "",
        ] {
            assert_eq!(entries.holds(folder), slow(folder), "{folder}");
        }
    }
}
