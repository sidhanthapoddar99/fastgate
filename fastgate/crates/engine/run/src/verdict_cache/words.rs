//! The files and folders that a check's own words name: those of its command lines and the values
//! of its variables. They count by content, for its key and for the gate alike.

use super::behind::own_words;
use super::named;
use super::reach::Checkout;
use fastgate_base::path::slashes;
use fastgate_workspace::config::{Loaded, Run, RunKind};
use fastgate_workspace::select::chosen::Chosen;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Paths from the checkout's top, whether or not something is there.
pub(super) struct Named {
    paths: BTreeSet<PathBuf>,
    /// Whether a folder counts with all that Git lists in it. For a test tool, its own graph says
    /// what counts of a folder that it gets.
    folders: bool,
    /// What the check writes again itself, from the project's main folder, which is `below`. Its key
    /// counts these files already, and knows that they change while it runs.
    written: Option<Chosen>,
    below: PathBuf,
}

impl Named {
    pub(super) fn of(top: &Path, loaded: &Loaded, (name, run): (&str, &Run)) -> Self {
        let root = canonical(&loaded.root);
        let below = root.strip_prefix(top).unwrap_or(&root);
        let cwd = run.cwd.as_ref().unwrap_or(&loaded.root);
        let from = canonical(cwd);
        let own = own_words(run);
        let mut paths = BTreeSet::new();
        for word in own
            .iter()
            .chain(run.env.values())
            .flat_map(|text| each(text))
        {
            paths.extend(named::paths(top, &from, word));
            // The project's own path may lead to the checkout through a link.
            let own = named::paths(&loaded.root, cwd, word);
            paths.extend(own.iter().map(|path| below.join(path)));
        }
        // The whole project says nothing about what is read of it.
        paths.retain(|path| !below.starts_with(path));
        let folders = matches!(run.kind, RunKind::Command { .. } | RunKind::PerFile(_));
        let leads = loaded.compiled.leads();
        let suites = leads.suites().iter().filter(|suite| suite.runs(name));
        let written = leads.to(name).into_iter().flat_map(|led| &led.rewrites);
        let written = written.chain(suites.flat_map(|suite| &suite.rewrites));
        let written: Vec<_> = written.cloned().collect();
        Self {
            paths,
            folders,
            written: Chosen::new(&written, "what a check writes", &mut Vec::new()),
            below: below.to_owned(),
        }
    }

    /// Whether a file that Git lists, or listed, counts.
    pub(super) fn holds(&self, path: &Path) -> bool {
        let mut above = path.ancestors().skip(1);
        let named = self.paths.contains(path)
            || self.folders && above.any(|folder| self.paths.contains(folder));
        named && !self.writes(path)
    }

    fn writes(&self, path: &Path) -> bool {
        let own = path.strip_prefix(&self.below).ok().and_then(slashes);
        let written = self.written.as_ref().zip(own);
        written.is_some_and(|(written, own)| written.holds(&own))
    }

    /// Each file that counts, by its whole path.
    pub(super) fn files(&self, checkout: &dyn Checkout) -> Vec<PathBuf> {
        let (top, mut found) = (checkout.root(), Vec::new());
        for path in &self.paths {
            if checkout.lists(path) {
                found.push(top.join(path));
            } else if self.folders {
                found.extend(checkout.under(path));
            }
        }
        found.retain(|path| path.strip_prefix(top).is_ok_and(|path| !self.writes(path)));
        found
    }
}

/// `text` and, when it holds more than one word, such as a line for a shell, each word in it.
pub(crate) fn each(text: &str) -> impl Iterator<Item = &str> {
    let apart = |letter: char| letter.is_whitespace() || "\"'`<>;|&()".contains(letter);
    let parts = text.split(apart).filter(|word| !word.is_empty());
    std::iter::once(text).chain(parts.filter(move |part| part.len() < text.len()))
}

/// `path` without links, or as it is when it leads nowhere yet.
pub(super) fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}
