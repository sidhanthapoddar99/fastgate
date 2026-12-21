//! Lands a branch on the branch that receives it, one landing per repository at a time.
//!
//! The merged tree comes from `git merge-tree`, which touches no checkout, so a conflict leaves
//! nothing behind. The branch then moves to the merge commit, and the checkout that already holds
//! it follows, where its builds are warm, and the caller gates that exact commit. The receiving
//! branch moves only after a green gate, by one compare and swap, which is the landing and is never
//! undone. A checkout that holds the receiving branch follows it after. This crate runs no check
//! itself: [`Driver::gate`] is the caller's.

mod bound;
mod follow;
mod git;
mod guard;
mod land;
mod lease;
mod owner;
mod resolve;
mod run;
mod stage;

pub use lease::Lease;
pub use stage::Stage;

use fastgate_diag::Diagnostic;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One landing to make.
#[derive(Debug, Clone)]
pub struct Request {
    /// A folder inside the repository.
    pub from: PathBuf,
    /// The branch to land.
    pub branch: String,
    /// The branch that receives it, when the caller names one.
    pub into: Option<String>,
    /// The project's version command, with `{base}` to fill in. Empty: none.
    pub version: Vec<String>,
    /// Words added after the version command's own.
    pub version_args: Vec<String>,
    /// The project's after-merge command, with `{commit}` to fill in. Empty: none.
    pub after: Vec<String>,
    /// Find the merged tree and stop, with no lease, no commit and no ref moved.
    pub dry_run: bool,
}

/// What the caller does for a landing.
pub trait Driver {
    /// Tells the person what the landing does now.
    fn say(&mut self, line: &str);
    /// Gates `commit` in `checkout`, every rung, and only that commit.
    fn gate(&mut self, checkout: &Path, commit: &str) -> GateVerdict;
    /// Whether the person asked to stop.
    fn interrupted(&self) -> bool;
}

/// How the gate of the merged commit ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateVerdict {
    Passed,
    Failed,
    CouldNotRun,
    Interrupted,
}

/// Why a landing stopped before its end.
#[derive(Debug)]
pub enum Stop {
    /// A step refused or failed; the diagnostic says why and what to do.
    Refused { stage: Stage, why: Box<Diagnostic> },
    /// The person asked to stop, before the receiving branch moved.
    Interrupted { stage: Stage },
    /// The receiving branch moved to the landed commit, which stands, but the files of `checkout`,
    /// which holds it, did not follow. `finish` is the one command that completes the move once
    /// the cause is gone, when the checkout is still exactly at the old commit.
    Pending {
        checkout: PathBuf,
        why: Box<Diagnostic>,
        finish: Option<String>,
    },
    /// Git gave no answer, and the receiving branch now holds a commit that is neither its old one
    /// nor the landed one, so whether the landing moved it first is not known.
    Unknown { why: Box<Diagnostic> },
}

/// A landing's end: what it did, and why it stopped when it did not land.
#[derive(Debug)]
pub struct Ended {
    pub report: Report,
    pub stop: Option<Stop>,
}

/// What a landing did, for the caller's report.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub branch: String,
    pub into: Option<String>,
    /// The checkout that holds the branch, where the gate runs.
    pub checkout: Option<PathBuf>,
    /// The checkout that holds the receiving branch: the one the merge found, then the one that
    /// held it when it landed, whose files follow it.
    pub into_checkout: Option<PathBuf>,
    /// The receiving branch's tip when the merge began.
    pub base: Option<String>,
    /// The merged tree, when the branch did not already contain the base.
    pub tree: Option<String>,
    pub merge_commit: Option<String>,
    pub version_commit: Option<String>,
    /// The commit the receiving branch points at, from the moment it moved, also when a checkout's
    /// files did not follow.
    pub landed: Option<String>,
    /// How long the landing waited for the lease.
    pub waited_ms: Option<u64>,
    /// Each stage that ran, with its time.
    pub stages: Vec<Timed>,
    /// The after-merge command's failure; the landing stands.
    #[serde(skip)]
    pub after: Option<Box<Diagnostic>>,
    /// What a successful after-merge command printed on standard output, such as a next step;
    /// `None` when none ran or it failed.
    pub after_output: Option<String>,
}

/// One stage's time.
#[derive(Debug, Clone, Serialize)]
pub struct Timed {
    pub stage: Stage,
    pub ms: u64,
}

impl Report {
    fn new(request: &Request) -> Self {
        Self {
            branch: request.branch.clone(),
            ..Self::default()
        }
    }

    fn timed(&mut self, stage: Stage, took: Duration) {
        let ms = fastgate_base::time::millis(took);
        self.stages.push(Timed { stage, ms });
    }
}

/// The merge lease's lock file of the repository that holds `from`: the same for every worktree
/// of the repository, whatever fastgate home or project ID a run uses.
pub fn lease_path(from: &Path) -> fastgate_diag::Result<PathBuf> {
    let common = fastgate_workspace::git::Repo::open(from)?.common_dir()?;
    Ok(lease::path(&common))
}

/// Lands `request.branch`, or stops with the receiving branch where it was.
pub fn merge(request: &Request, driver: &mut dyn Driver) -> Ended {
    land::merge(request, driver)
}
