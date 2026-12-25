//! Which test files a group hands to its test tool.

use super::At;
use crate::config::form::facts::{Facts, Globs};
use crate::config::form::keys::words::{Text, Texts};
use crate::config::form::lower::out::placed;
use crate::config::keys::target::Runner;
use crate::init::tree::{name, within};
use crate::select::braces::alternatives;

/// What the tool gets, from its working folder. Empty for all that it finds there.
pub(crate) enum Files {
    /// There is no test file.
    None,
    Whole,
    Named(Texts),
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
    /// Whether the group names its files, or takes those of the boundary.
    own: bool,
}

pub(crate) fn of(facts: &Facts<'_>, at: &At<'_>, runner: Runner) -> Files {
    let own = &at.group.value.files;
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
        written,
        own: !own.is_empty(),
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

    fn is_test(&self, path: &str) -> bool {
        let whole = |glob: &Text| glob.value == path;
        self.has(path)
            && self.named(path).is_some()
            && self.at.lane.globs.holds(path)
            && (is_test(self.runner, path) || (self.own && self.written.iter().any(whole)))
            && holds(&self.globs, &self.written, path)
    }

    fn folders(&self, facts: &Facts<'_>, folders: &[Text]) -> Files {
        let tested = |folder: &&Text| {
            self.at.is_made(&folder.value)
                || facts.any_file(&folder.value, &|path| self.is_test(path))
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
        for base in &self.globs.bases {
            facts.each_file(base, &mut |path| {
                if self.is_test(path) {
                    files.push(path.to_owned());
                }
            });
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

/// A folder in the list means every file below it.
fn holds(globs: &Globs, written: &[Text], path: &str) -> bool {
    let folder = |glob: &Text| {
        let plain = glob.value.trim_end_matches('/');
        !plain.starts_with('!') && within(path, plain)
    };
    globs.holds(path) || written.iter().any(folder)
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
    written.iter().map(plain).collect()
}

/// `path` as seen from `folder`.
fn below<'p>(path: &'p str, folder: &str) -> Option<&'p str> {
    if folder.is_empty() {
        return Some(path);
    }
    path.strip_prefix(folder)?.strip_prefix('/')
}

/// Whether a test tool takes the file for a test by its name.
fn is_test(runner: Runner, path: &str) -> bool {
    let Some((stem, end)) = name(path).rsplit_once('.') else {
        return false;
    };
    if runner == Runner::Pytest {
        return end == "py" && (stem.starts_with("test_") || stem.ends_with("_test"));
    }
    let script = matches!(
        end,
        "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs"
    );
    let marked = [".test", ".spec"].iter().any(|mark| stem.ends_with(mark));
    let bun = runner == Runner::Bun && ["_test", "_spec"].iter().any(|mark| stem.ends_with(mark));
    let jest = runner == Runner::Jest && path.split('/').any(|part| part == "__tests__");
    script && (marked || bun || jest)
}
