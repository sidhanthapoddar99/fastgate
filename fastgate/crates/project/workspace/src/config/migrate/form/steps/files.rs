//! The test files that a check names, from the main folder, wherever its tests start.

use crate::config::form::facts::Facts;
use crate::config::keys::target::{Runner, TargetDef};
use crate::config::migrate::form::plan::cover::{Globs, folder, joined, original};
use crate::config::migrate::form::plan::role::by_name;

/// The files of a check as its config names them, in order: the last one that matches wins.
#[derive(Debug, Default)]
pub(super) struct Tests {
    globs: Vec<String>,
    runner: Option<Runner>,
}

impl Tests {
    pub(super) fn of(def: &TargetDef, paths: &[String]) -> Self {
        let start = folder(def.cwd.as_ref().map_or("", |cwd| &cwd.value));
        let mut globs: Vec<String> = match &def.test_files {
            Some(files) => {
                let root = files.value.root.as_ref();
                let root = root.map_or(start.clone(), |root| folder(root));
                let globs = files.value.patterns.iter();
                globs.map(|glob| joined(&root, glob)).collect()
            }
            None => {
                let globs = def.paths.iter();
                globs.map(|path| joined(&start, &path.value)).collect()
            }
        };
        // A tool that starts in a folder without a list finds the tests of that folder itself.
        let finds = by_name(def.runner);
        if finds && globs.iter().all(|glob| glob.starts_with('!')) {
            globs.insert(0, start.clone());
        }
        // Tests may run in a copy that a recipe makes. They are the ones of the project all the same.
        if let Some(own) = original(paths, &start) {
            let copy = start[..start.len() - own.len()].to_owned();
            for glob in &mut globs {
                *glob = glob.replacen(&copy, "", 1);
            }
        }
        let runner = finds.then_some(def.runner);
        Self { globs, runner }
    }

    pub(super) fn extend(&mut self, other: Self) {
        self.globs.extend(other.globs);
    }

    /// Both lists for a person. Nothing when they name the same tests, and else each what only it
    /// has.
    pub(super) fn said(
        &self,
        new: &Self,
        (paths, tree): (&[String], &Facts<'_>),
    ) -> (String, String) {
        if self.globs == new.globs {
            return (String::new(), String::new());
        }
        let (old, own) = (self.tests(paths, tree), new.tests(paths, tree));
        let only = |one: &[&str], other: &[&str]| {
            let only = one.iter().filter(|path| !other.contains(path));
            only.copied().collect::<Vec<_>>().join(" ")
        };
        if old.is_empty() && own.is_empty() {
            // A recipe makes them, so only the names can be compared.
            return (self.globs.join(" "), new.globs.join(" "));
        }
        (only(&old, &own), only(&own, &old))
    }

    /// The test files that the project has. The old form listed other files too, which the test
    /// tool then left out by their names. A file counts where only the tool can say whether it is
    /// one.
    fn tests<'p>(&self, paths: &'p [String], tree: &Facts<'_>) -> Vec<&'p str> {
        if self.globs.is_empty() {
            return Vec::new();
        }
        let chosen = Globs::new(self.globs.iter().map(String::as_str));
        let is_test = |path: &&str| {
            let may_be = |tool| tree.takes(tool, path) || tree.unread(tool, path).is_some();
            self.runner.is_none_or(may_be)
        };
        let paths = paths.iter().map(String::as_str);
        paths
            .filter(is_test)
            .filter(|path| chosen.holds(path))
            .collect()
    }
}
