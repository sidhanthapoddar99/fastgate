//! Which files a test tool takes for tests by their names. A project can give its tests names of
//! its own in the tool's settings. A test that fastgate does not know is one that nobody runs, so
//! where it is not certain, more files count and not fewer.

use super::{Facts, is_test};
use crate::config::form::keys::words::Language;
use crate::config::keys::target::Runner;
use crate::init::tree::folder;
use globset::{GlobBuilder, GlobMatcher};
use std::sync::Arc;

mod literal;
mod pytest;
mod script;

pub(crate) use pytest::split as pytest_words;

/// What the settings in one folder say about the names of tests.
#[derive(Debug, Default)]
struct Said {
    /// The usual names count too.
    usual: bool,
    /// The project's own, for a path from the main folder.
    own: Vec<GlobMatcher>,
    unread: Option<Unread>,
    /// The words that they add to every call of the tool.
    added: Vec<String>,
}

/// Settings that name the tests in a way that only their tool can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unread {
    pub(crate) file: String,
    pub(crate) key: &'static str,
    /// The key that takes globs.
    pub(crate) plain: &'static str,
}

/// The names that count in one folder: what the settings there and in each folder above say.
#[derive(Debug, Clone)]
pub(super) struct Names {
    /// No settings are known yet.
    silent: bool,
    usual: bool,
    own: Vec<Arc<GlobMatcher>>,
    unread: Option<Unread>,
    /// Those of the nearest folder with settings alone, because the tool reads no other.
    added: Arc<[String]>,
}

impl Names {
    fn with(&self, said: Said) -> Self {
        let mut all = self.clone();
        all.usual = said.usual || (all.usual && !all.silent);
        all.silent = false;
        all.own.extend(said.own.into_iter().map(Arc::new));
        all.unread = said.unread.or(all.unread);
        all.added = said.added.into();
        all
    }
}

/// The end of a path as a glob. In some lists a `*` also stands for folders.
fn ending(glob: &str, crosses: bool) -> Option<GlobMatcher> {
    let glob = format!("{{,**/}}{glob}");
    let mut glob = GlobBuilder::new(&glob);
    let glob = glob
        .empty_alternates(true)
        .literal_separator(!crosses)
        .build()
        .ok()?;
    Some(glob.compile_matcher())
}

/// Whether the tool can hold tests in a file with this ending.
fn is_code(runner: Runner, path: &str) -> bool {
    let end = path.rsplit_once('.').map_or("", |(_, end)| end);
    match runner {
        Runner::Pytest => end == "py",
        _ => matches!(
            end,
            "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs"
        ),
    }
}

impl Facts<'_> {
    /// Whether the tool takes the file for a test.
    pub(crate) fn takes(&self, runner: Runner, path: &str) -> bool {
        // Bun has no setting for the names.
        if runner == Runner::Bun || !is_code(runner, path) {
            return is_test(runner, path);
        }
        let names = self.names(runner, folder(path));
        (names.usual && is_test(runner, path)) || names.own.iter().any(|glob| glob.is_match(path))
    }

    /// Whether the file is a test of the language by its name, whatever tool the project has. In
    /// Rust any file can hold tests.
    pub(crate) fn shows_test(&self, language: Language, path: &str) -> bool {
        let tools: &[Runner] = match language {
            Language::Rust => return path.ends_with(".rs"),
            Language::Python => &[Runner::Pytest],
            Language::TypeScript | Language::JavaScript => {
                &[Runner::Bun, Runner::Jest, Runner::Vitest]
            }
            // Their one tool finds the tests itself, and is always known.
            Language::Go | Language::C | Language::CSharp => &[],
        };
        tools.iter().any(|tool| self.takes(*tool, path))
    }

    /// The settings that keep it open whether this file is a test.
    pub(crate) fn unread(&self, runner: Runner, path: &str) -> Option<Unread> {
        if runner == Runner::Bun || !is_code(runner, path) {
            return None;
        }
        self.names(runner, folder(path)).unread.clone()
    }

    /// The words that pytest's own settings add to a call for the tests in this folder.
    pub(crate) fn pytest_adds(&self, at: &str) -> Arc<[String]> {
        Arc::clone(&self.names(Runner::Pytest, at).added)
    }

    fn names(&self, runner: Runner, at: &str) -> Arc<Names> {
        let key = (runner.name(), at.to_owned());
        if let Some(known) = self.names.borrow().get(&key) {
            return Arc::clone(known);
        }
        let above = match at {
            "" => Arc::new(Names {
                silent: true,
                usual: true,
                own: Vec::new(),
                unread: None,
                added: Arc::default(),
            }),
            _ => self.names(runner, folder(at)),
        };
        let said = match runner {
            Runner::Pytest => self.pytest_names(at),
            Runner::Vitest => self.vitest_names(at),
            _ => self.jest_names(at),
        };
        let names = said.map_or(above.clone(), |said| Arc::new(above.with(said)));
        self.names.borrow_mut().insert(key, Arc::clone(&names));
        names
    }
}
