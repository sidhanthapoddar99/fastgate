//! The check of one project, for the command and for whoever else asks.

use super::fault;
use crate::frame::spec::Failure;
use fastgate_base::time::now_ms;
use fastgate_store::Home;
use fastgate_vulnerabilities::{Language, Policy, Report};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use std::path::Path;

/// Checks the project's lockfiles and judges what they show.
pub(super) fn project(home: &Home, loaded: &Loaded) -> Result<Report, Failure> {
    let files = Repo::open(&loaded.root)?.file_candidates()?;
    let policy = Policy {
        every: super::EVERY,
        ..Policy::default()
    };
    let checked = fastgate_vulnerabilities::check(home, &loaded.root, &files, |_| false);
    Ok(Report::new(checked.map_err(fault)?, &policy, now_ms()))
}

/// The languages of the lockfiles in the checkout at `folder`, or none where there is no checkout.
pub(super) fn languages(folder: &Path) -> Vec<Language> {
    let files = Repo::open(folder).and_then(|repo| repo.file_candidates());
    fastgate_vulnerabilities::languages(&files.unwrap_or_default())
}
