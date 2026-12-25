//! Which folders hold the project file of a language for a set of paths.

use super::{Facts, Globs};
use crate::config::form::keys::words::Language;
use crate::init::tree::{join, upward};
use std::collections::BTreeSet;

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

    fn roots_of(&self, base: &str, paths: &Globs, language: Language) -> Vec<String> {
        let marks = marks(language);
        let marked = |folder: &str| marks.iter().any(|mark| self.is_file(&join(folder, mark)));
        if marked(base) {
            return vec![base.to_owned()];
        }
        let inside = |folder: &str| marks.iter().any(|mark| paths.holds(&join(folder, mark)));
        let below = self.below(base, &|folder| marked(folder) && inside(folder));
        if !below.is_empty() {
            return below;
        }
        let above = upward(base).find(|folder| marked(folder));
        above.map(str::to_owned).into_iter().collect()
    }

    /// The highest folders below `base` that `found` takes. Nothing below one of them is asked.
    fn below(&self, base: &str, found: &dyn Fn(&str) -> bool) -> Vec<String> {
        let mut roots = Vec::new();
        let mut open = vec![base.to_owned()];
        while let Some(folder) = open.pop() {
            for name in self.folders(&folder) {
                let inner = join(&folder, &name);
                if found(&inner) {
                    roots.push(inner);
                } else {
                    open.push(inner);
                }
            }
        }
        roots.sort_unstable();
        roots
    }

    /// Whether a file below `folder`, or `folder` itself, is one that `wanted` takes.
    pub(crate) fn any_file(&self, folder: &str, wanted: &dyn Fn(&str) -> bool) -> bool {
        let mut found = false;
        self.walk(folder, &mut |path| {
            found = found || wanted(path);
            !found
        });
        found
    }

    /// Every file below `folder` that can be the project's own code.
    pub(crate) fn each_file(&self, folder: &str, each: &mut dyn FnMut(&str)) {
        self.walk(folder, &mut |path| {
            each(path);
            true
        });
    }

    /// Goes through the files below `folder` for as long as `next` wants more.
    fn walk(&self, folder: &str, next: &mut dyn FnMut(&str) -> bool) {
        if self.is_file(folder) {
            next(folder);
            return;
        }
        let mut open = vec![folder.to_owned()];
        while let Some(folder) = open.pop() {
            let listing = self.listing(&folder);
            for name in &listing.files {
                if !next(&join(&folder, name)) {
                    return;
                }
            }
            let folders = listing.folders.iter().rev();
            open.extend(folders.map(|name| join(&folder, name)));
        }
    }

    /// The names of the folders in `folder` that can hold the project's own code.
    pub(super) fn folders(&self, folder: &str) -> Vec<String> {
        self.listing(folder).folders.clone()
    }
}

/// Whether a folder can hold the project's own code.
pub(super) fn own_folder(name: &str) -> bool {
    !name.starts_with('.') && !SKIPPED.contains(&name)
}
