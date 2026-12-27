//! Which folders hold the project file of a language for a set of paths.

use super::{Base, Facts, Globs, Names};
use crate::config::form::keys::words::Language;
use crate::init::dotnet;
use crate::init::tree::{join, upward};
use std::collections::BTreeSet;
use std::sync::Arc;

/// The files that make a folder a project of the language.
fn marks(language: Language) -> &'static [&'static str] {
    match language {
        Language::Rust => &["Cargo.toml"],
        Language::Python => &["pyproject.toml", "setup.py", "setup.cfg", "pytest.ini"],
        Language::TypeScript | Language::JavaScript => &["package.json"],
        Language::Go => &["go.mod"],
        Language::C => &["CMakeLists.txt"],
        Language::CSharp => &[],
    }
}

/// Whether a file with this name makes its folder a project of a language.
pub(crate) fn marks_project(name: &str) -> bool {
    let mut languages = Language::ALL.into_iter();
    languages.any(|language| marks(language).contains(&name)) || dotnet::is_project(name)
}

/// Folders of other people's code and of build results.
const SKIPPED: [&str; 5] = ["node_modules", "target", "vendor", "venv", "__pycache__"];

impl Facts<'_> {
    /// Each folder that holds the language's project file: at the head of a glob, else below it,
    /// else the nearest one above. A Cargo package stands for its workspace. Without any it is the
    /// main folder.
    pub(crate) fn roots(&self, paths: &Globs, language: Language) -> Vec<String> {
        let mut roots = BTreeSet::new();
        for base in &paths.bases {
            roots.extend(self.roots_of(base, paths, language));
        }
        if language == Language::Rust {
            roots = roots.iter().map(|at| self.cargo_workspace(at)).collect();
        }
        if roots.is_empty() {
            roots.insert(String::new());
        }
        roots.into_iter().collect()
    }

    fn roots_of(&self, base: &Base, paths: &Globs, language: Language) -> Vec<String> {
        let marks = marks(language);
        let marked = |folder: &str| marks.iter().any(|mark| self.is_file(&join(folder, mark)));
        if marked(&base.path) {
            return vec![base.path.clone()];
        }
        let inside = |folder: &str| marks.iter().any(|mark| paths.holds(&join(folder, mark)));
        let below = self.below(base, &|folder| marked(folder) && inside(folder));
        if !below.is_empty() {
            return below;
        }
        let above = upward(&base.path).find(|folder| marked(folder));
        above.map(str::to_owned).into_iter().collect()
    }

    /// The highest folders below `base` that `found` takes. Nothing below one of them is asked.
    fn below(&self, base: &Base, found: &dyn Fn(&str) -> bool) -> Vec<String> {
        let mut roots = Vec::new();
        let mut level = vec![base.path.clone()];
        for _ in 0..base.depth {
            level = self.inner(&level);
            if level.is_empty() {
                break;
            }
            // The listings are needed next, and say what is in a folder without asking the disk.
            self.list_all(&level);
            let (own, others) = level.into_iter().partition(|folder| found(folder));
            level = others;
            roots.extend::<Vec<String>>(own);
        }
        roots.sort_unstable();
        roots
    }

    /// The folders in each of `folders` that can hold the project's own code.
    fn inner(&self, folders: &[String]) -> Vec<String> {
        let inner = folders.iter().flat_map(|folder| {
            let listing = self.listing(folder);
            let names = listing.folders.iter();
            names.map(|name| join(folder, name)).collect::<Vec<_>>()
        });
        inner.collect()
    }

    /// Whether a file below `folder`, or `folder` itself, is one that `wanted` takes.
    pub(crate) fn any_file(&self, folder: &str, wanted: &dyn Fn(&str) -> bool) -> bool {
        self.any_file_of((folder, usize::MAX), wanted)
    }

    /// As [`Self::any_file`], in this many folders below the first.
    pub(crate) fn any_file_of(&self, at: (&str, usize), wanted: &dyn Fn(&str) -> bool) -> bool {
        let mut found = false;
        self.walk(at, &mut |path| {
            found = found || wanted(path);
            !found
        });
        found
    }

    /// Every file at the head of a glob that can be the project's own code.
    pub(crate) fn each_file(&self, base: &Base, each: &mut dyn FnMut(&str)) {
        if self.is_file(&base.path) {
            return each(&base.path);
        }
        let key = (base.path.clone(), base.depth);
        let held = self.below.borrow().get(&key).cloned();
        // Several groups and checks ask for the files of one boundary.
        let files = held.unwrap_or_else(|| {
            let files: Names = self.files_below(base).into();
            self.below.borrow_mut().insert(key, Arc::clone(&files));
            files
        });
        files.iter().for_each(|path| each(path));
    }

    fn files_below(&self, base: &Base) -> Vec<String> {
        let mut files = Vec::new();
        let mut level = vec![base.path.clone()];
        let mut depth = base.depth;
        while !level.is_empty() {
            self.list_all(&level);
            for folder in &level {
                let listing = self.listing(folder);
                files.extend(listing.files.iter().map(|name| join(folder, name)));
            }
            if depth == 0 {
                break;
            }
            depth -= 1;
            level = self.inner(&level);
        }
        files
    }

    /// First matching name in the same project folders used for group discovery.
    pub(crate) fn first_file(&self, wanted: impl Fn(&str) -> bool) -> Option<String> {
        let mut first = None;
        self.walk(("", usize::MAX), &mut |path| {
            if wanted(path) {
                first = Some(path.to_owned());
            }
            first.is_none()
        });
        first
    }

    /// Goes through the files below `folder` for as long as `next` wants more.
    fn walk(&self, (folder, depth): (&str, usize), next: &mut dyn FnMut(&str) -> bool) {
        if self.is_file(folder) {
            next(folder);
            return;
        }
        let mut open = vec![(folder.to_owned(), depth)];
        while let Some((folder, depth)) = open.pop() {
            let listing = self.listing(&folder);
            for name in &listing.files {
                if !next(&join(&folder, name)) {
                    return;
                }
            }
            if depth > 0 {
                let folders = listing.folders.iter().rev();
                open.extend(folders.map(|name| (join(&folder, name), depth - 1)));
            }
        }
    }

    /// The names of the folders in `folder` that can hold the project's own code.
    pub(super) fn folders(&self, folder: &str) -> Vec<String> {
        self.listing(folder).folders.clone()
    }
}

/// Whether a folder can hold the project's own code.
pub(crate) fn own_folder(name: &str) -> bool {
    !name.starts_with('.') && !SKIPPED.contains(&name)
}
