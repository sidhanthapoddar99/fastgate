//! Which files are there, for somebody who asks for many names in few folders.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The names in one folder, in small letters, because a disk may take `A` for `a`. `None` for a
/// folder that does not say what it holds.
type Names = Option<BTreeSet<String>>;

/// The disk. Each folder is read once, and only a file that its folder may hold is looked at.
#[derive(Default)]
pub(super) struct Disk<'a> {
    gone: Option<&'a BTreeSet<PathBuf>>,
    folders: RefCell<HashMap<PathBuf, Rc<Names>>>,
}

impl<'a> Disk<'a> {
    /// The disk with each file of `gone` where it stood.
    pub(super) fn with(gone: &'a BTreeSet<PathBuf>) -> Self {
        Self {
            gone: Some(gone),
            ..Self::default()
        }
    }

    /// Whether `folder` may hold a file or a folder whose name is `name`, or begins with it.
    pub(super) fn may_hold(&self, folder: &Path, name: &str, begins: bool) -> bool {
        self.any(folder, name, |names, name| {
            let from = (Bound::Included(name), Bound::Unbounded);
            let first = names.range::<str, _>(from).next();
            first.is_some_and(|found| found == name || begins && found.starts_with(name))
        })
    }

    /// The path of each of `names` that is a file in `folder`.
    pub(super) fn files(
        &self,
        folder: &Path,
        names: impl IntoIterator<Item = String>,
    ) -> impl Iterator<Item = PathBuf> {
        let may = |name: &String| self.may_hold(folder, name, false);
        let paths = names.into_iter().filter(may).map(|name| folder.join(name));
        paths.filter(|path| self.gone.is_some_and(|gone| gone.contains(path)) || path.is_file())
    }

    /// What `says` finds of `name` in `folder`. A name with other letters than ASCII can be written
    /// in two ways, so only a look at the file itself can tell.
    fn any(
        &self,
        folder: &Path,
        name: &str,
        says: impl Fn(&BTreeSet<String>, &str) -> bool,
    ) -> bool {
        let known = self.folders.borrow().get(folder).cloned();
        let names = known.unwrap_or_else(|| {
            let names = Rc::new(self.names(folder));
            let kept = (folder.to_owned(), Rc::clone(&names));
            self.folders.borrow_mut().extend([kept]);
            names
        });
        let says = |names| says(names, &name.to_ascii_lowercase());
        !name.is_ascii() || names.as_ref().as_ref().is_none_or(says)
    }

    fn names(&self, folder: &Path) -> Names {
        let mut found = names(folder)?;
        for path in self.gone.into_iter().flatten() {
            let below = path.strip_prefix(folder).ok();
            let next = below.and_then(|below| below.components().next());
            found.extend(next.map(|next| small(next.as_os_str())));
        }
        Some(found)
    }
}

fn small(name: &std::ffi::OsStr) -> String {
    name.to_string_lossy().to_ascii_lowercase()
}

fn names(folder: &Path) -> Names {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(why) if matches!(why.kind(), NotFound | NotADirectory) => return Some(BTreeSet::new()),
        Err(_) => return None,
    };
    let name = |entry: std::fs::DirEntry| small(&entry.file_name());
    entries.map(|entry| entry.map(name).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_read_once_and_a_file_that_is_gone_counts_where_it_stood() {
        let dir = tempfile::tempdir().expect("a folder");
        let top = dir.path();
        let write = |name: &str| std::fs::write(top.join(name), "").expect("a file");
        let accent = "\u{e9}t\u{e9}.ts";
        write("Setup.ts");
        write(accent);
        std::fs::create_dir(top.join("web.ts")).expect("a folder");
        let gone = [top.join("old/deep/one.ts")].into();
        let disk = Disk::with(&gone);
        let file = |disk: &Disk<'_>, folder: &str, name: &str| {
            let names = [name.to_owned()];
            disk.files(&top.join(folder), names).count() == 1
        };
        for (folder, name, there) in [
            ("", "Setup.ts", true),
            ("", accent, true),
            ("", "\u{e9}.ts", false),
            ("", "web.ts", false),
            ("none", "Setup.ts", false),
            ("Setup.ts", "x", false),
            ("old/deep", "one.ts", true),
            ("old", "deep", false),
        ] {
            assert_eq!(file(&disk, folder, name), there, "{folder} {name}");
        }
        for (name, whole, begins) in [
            ("Set", false, true),
            ("old", true, true),
            ("a", false, false),
        ] {
            assert_eq!(disk.may_hold(top, name, false), whole, "{name}");
            assert_eq!(disk.may_hold(top, name, true), begins, "{name}");
        }
        write("late.ts");
        assert!(!file(&disk, "", "late.ts"), "the folder was read again");
        assert!(file(&Disk::default(), "", "late.ts"));
    }
}
