//! Says which packages and CI steps of a project have a known vulnerability. A refresh, which is a
//! process of its own, copies the public lists to this machine; a check only reads the project's
//! files and that copy, so it never waits for a network and no name leaves the machine.

mod check;
mod language;
mod list;
mod lockfile;
mod named;
mod projects;
mod report;
mod severity;
mod steps;
/// A made-up list and its server, for the tests of the crates that use this one.
#[cfg(any(test, feature = "test-lists"))]
pub mod testing;
mod unread;
mod version;

pub use check::{Checked, Lockfile, Match, Outcome, check};
pub use language::Language;
pub use list::{
    Detail, Every, Kind, ListState, Refreshed, Source, Table, When, clear, confine, due, refresh,
};
pub use named::{Given, Named};
pub use projects::{Machine, Seen, checkouts, forget, note, projects};
pub use report::{About, Accept, Finding, List, Policy, REFRESH, Read, Report, Unknown, Verdict};
pub use severity::Severity;
pub use steps::{Act, Affected, Step};
pub use unread::Unread;

/// The lists that the lockfiles and CI files among `files` need.
pub fn languages(files: &[String]) -> Vec<Language> {
    used(&lockfile::find(files).lockfiles)
}

fn used(found: &[lockfile::Found]) -> Vec<Language> {
    let mut languages: Vec<_> = found.iter().map(|found| found.language).collect();
    languages.sort_unstable();
    languages.dedup();
    languages
}

/// The latest of these versions of one package.
pub fn latest(language: Language, versions: &[&str]) -> Option<String> {
    let versions = versions.iter().map(|version| (*version).to_owned());
    versions.reduce(|a, b| version::later(language, a, b))
}
