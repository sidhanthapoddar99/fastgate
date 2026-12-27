//! Which test files a group hands to its test tool.

use super::At;
use crate::config::form::facts::{Facts, Globs, Unread};
use crate::config::form::folders::written;
use crate::config::form::keys::words::{Text, Texts};
use crate::config::form::lower::out::placed;
use crate::config::keys::target::Runner;
use crate::init::tree::within;
use crate::select::braces::alternatives;
use std::collections::BTreeSet;

/// What the tool gets, from its working folder. Empty for all that it finds there.
pub(crate) enum Files {
    /// There is no test file.
    None,
    Whole,
    Named(Texts),
    /// Each file must be named to the tool, and its settings do not show which ones are tests.
    Unread(Text, Unread),
}

/// One question about the files of a group: which of them the tool gets.
struct Search<'a> {
    at: &'a At<'a>,
    runner: Runner,
    /// The folder where the tool starts.
    cwd: &'a str,
    /// The list that chooses, each `{a,b}` as entries of their own.
    written: Texts,
    globs: Globs,
    /// The entries of the group's own list that name files, such as `check_*.py`. Whoever wrote
    /// one says that these are tests.
    tests: Globs,
}

pub(crate) fn of(facts: &Facts<'_>, at: &At<'_>, runner: Runner) -> Files {
    let own = &at.group.value.files;
    // The boundary's project itself is made, and nobody knows its files before.
    if at.made && at.own_root.is_none() && own.is_empty() {
        return Files::Whole;
    }
    let written = if own.is_empty() {
        &at.lane.boundary().paths
    } else {
        own
    };
    let written: Texts = written.iter().flat_map(spelled).collect();
    let search = Search {
        at,
        runner,
        cwd: &at.folder().value,
        globs: Globs::new(written.iter().map(|glob| glob.value.as_str())),
        tests: Globs::new(
            own.iter()
                .map(|glob| glob.value.as_str())
                .filter(|glob| says(glob)),
        ),
        written,
    };
    // A list of folders stays a list of folders, so a new file in one of them changes no command.
    match folders(&search.written) {
        Some(folders) if folders.iter().all(|at| search.sees(&at.value)) => {
            search.folders(facts, &folders)
        }
        _ => search.files(facts),
    }
}

impl Search<'_> {
    /// `path` as the tool names it. A file outside the folder where the tests run keeps its name
    /// below the boundary's root there, because a recipe copies it.
    fn named<'p>(&self, path: &'p str) -> Option<&'p str> {
        let here = below(path, self.cwd);
        here.or_else(|| below(path, &self.at.root.value).filter(|_| self.at.made))
    }

    /// Whether the folder can be named to the tool, or holds all that the tool finds by itself.
    fn sees(&self, folder: &str) -> bool {
        self.at.is_made(folder) || self.is_whole(folder) || self.named(folder).is_some()
    }

    fn is_whole(&self, folder: &str) -> bool {
        within(self.cwd, folder) || (self.at.made && within(&self.at.root.value, folder))
    }

    /// Whether the file is one of this project. A group with a folder of its own also takes a file
    /// that lies in no project of the boundary, once.
    fn has(&self, path: &str) -> bool {
        let at = self.at;
        if within(path, &at.root.value) {
            return true;
        }
        let roots = &at.lane.roots;
        at.group.value.root.is_some()
            && roots
                .first()
                .is_some_and(|first| first.value == at.root.value)
            && roots.iter().all(|root| !within(path, &root.value))
    }

    /// Whether the group can hand this file to its tool.
    fn can(&self, path: &str) -> bool {
        self.has(path)
            && self.named(path).is_some()
            && self.at.scope.holds(path)
            && self.globs.holds(path)
    }

    fn is_test(&self, facts: &Facts<'_>, path: &str) -> bool {
        (facts.takes(self.runner, path) || self.tests.holds(path)) && self.can(path)
    }

    /// Whether the file is a test, or only the tool can say so.
    fn may_be(&self, facts: &Facts<'_>, path: &str) -> bool {
        self.is_test(facts, path) || (facts.unread(self.runner, path).is_some() && self.can(path))
    }

    fn folders(&self, facts: &Facts<'_>, folders: &[Text]) -> Files {
        // A named whole suite, or the package's plain test command, lets the
        // tool say which files count. A restricted path must still match.
        let group = &self.at.group.value;
        if group.files.is_empty()
            && group.flags.is_empty()
            && folders.iter().any(|folder| self.is_whole(&folder.value))
            && (self.at.lane.boundary().test.is_some() || facts.calls(self.cwd, self.runner))
        {
            return Files::Whole;
        }
        let tested = |folder: &&Text| {
            self.at.is_made(&folder.value)
                || facts.any_file(&folder.value, &|path| self.may_be(facts, path))
        };
        let folders: Vec<&Text> = folders.iter().filter(tested).collect();
        if folders.is_empty() {
            return Files::None;
        }
        if folders.iter().any(|folder| self.is_whole(&folder.value)) {
            return Files::Whole;
        }
        let named = folders.iter().filter_map(|folder| {
            let inner = self.named(&folder.value)?;
            Some(placed(folder, inner.to_owned()))
        });
        Files::Named(named.collect())
    }

    fn files(&self, facts: &Facts<'_>) -> Files {
        let mut files = Vec::new();
        let mut open = None;
        for base in &self.globs.bases {
            facts.each_file(base, &mut |path| {
                if self.is_test(facts, path) {
                    files.push(path.to_owned());
                } else if open.is_none() {
                    open = facts.unread(self.runner, path).filter(|_| self.can(path));
                }
            });
        }
        let asks = |glob: &&Text| folders(std::slice::from_ref(*glob)).is_none();
        let first = || Some(written(&self.written).next()?.0);
        let glob = self.written.iter().find(asks).or_else(first);
        if let Some((open, glob)) = open.zip(glob) {
            return Files::Unread(glob.clone(), open);
        }
        // What a recipe makes may not be there yet, so its name is taken as it stands.
        let made = self.written.iter().map(|at| at.value.as_str());
        let made = made.filter(|name| self.at.is_made(name) && !is_glob(name));
        files.extend(made.map(str::to_owned));
        files.sort_unstable();
        files.dedup();
        let first = self.written.first();
        let place = first.map_or_else(|| self.at.place(), |first| placed(first, ()));
        let files: Texts = files
            .iter()
            .filter_map(|path| Some(placed(&place, self.named(path)?.to_owned())))
            .collect();
        match files.is_empty() {
            true => Files::None,
            false => Files::Named(files),
        }
    }
}

/// Every glob that the braces of one stand for.
fn spelled(at: &Text) -> Texts {
    let all = alternatives(&at.value).unwrap_or_else(|| vec![at.value.clone()]);
    let mut all: Texts = all.into_iter().map(|glob| placed(at, glob)).collect();
    all.sort_by(|a, b| a.value.cmp(&b.value));
    all
}

/// Whether an entry names files, and not only a folder or an ending: `check_*.py`, not `*.py`.
fn says(glob: &str) -> bool {
    let name = glob.rsplit('/').next().unwrap_or(glob);
    let stem = name.rsplit_once('.').map_or("", |(stem, _)| stem);
    !glob.starts_with('!') && stem.contains(char::is_alphanumeric)
}

fn is_glob(text: &str) -> bool {
    text.contains(['*', '?', '[', '{', '!'])
}

/// The list as plain folders, when it says nothing else.
fn folders(written: &[Text]) -> Option<Texts> {
    let plain = |glob: &Text| {
        let folder = glob.value.strip_suffix("/**").unwrap_or(&glob.value);
        let folder = folder.trim_end_matches('/');
        let folder = if folder == "**" { "" } else { folder };
        (!is_glob(folder)).then(|| placed(glob, folder.to_owned()))
    };
    let mut folders: Texts = written.iter().map(plain).collect::<Option<_>>()?;
    let mut known = BTreeSet::new();
    folders.retain(|folder| known.insert(folder.value.clone()));
    Some(folders)
}

/// `path` as seen from `folder`.
fn below<'p>(path: &'p str, folder: &str) -> Option<&'p str> {
    if folder.is_empty() {
        return Some(path);
    }
    path.strip_prefix(folder)?.strip_prefix('/')
}
