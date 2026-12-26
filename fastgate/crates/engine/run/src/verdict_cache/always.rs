//! The passes of a target that sets `cache-inputs = "never"`.
//!
//! Nobody named what it reads, so no ordinary run reuses one. A gate that finds everything else
//! unchanged may, for a day: its key holds the whole checkout, the ignored files and Git's own
//! state with it. What lies outside, such as a service or a list on the network, no key can hold,
//! so the pass says only that the target was green a short while ago over these very files.
//!
//! A new attempt replaces its earlier result before the first process starts. A failure
//! invalidates every checkout's result for this target.

use super::snapshot::{Snapshot, until};
use super::{Run, VerdictKey};
use fastgate_cache::{Unkeyable, declared::Listing, ordinary::KeyedRun};
use fastgate_workspace::config::{Loaded, keys::target::CacheInputs};
use std::ffi::OsString;
use std::time::Duration;

/// How long such a pass answers for its target after the run that made it.
pub const DAY: Duration = Duration::from_hours(24);

/// What a run does with the passes of the targets that always run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Always {
    /// They run, and keep no pass.
    #[default]
    Runs,
    /// They run, and a green one keeps its pass for a later gate.
    Keeps,
    /// One whose pass is no older than a day is answered from it.
    Answers,
}

/// Whether `target` sets `cache-inputs = "never"`.
pub fn always_runs(loaded: &Loaded, target: &str) -> bool {
    let defined = loaded.project.target.get(target);
    defined.is_some_and(|target| target.value.cache_inputs == CacheInputs::Never)
}

/// Whether `target` always runs because it has no `reads`, rather than `reuse: false`.
pub(super) fn missing_reads(loaded: &Loaded, target: &str) -> bool {
    let defined = loaded.project.target.get(target);
    defined.is_some_and(|target| target.value.says_reads == Some(false))
}

/// What the key of a target holds beside its own inputs: for one that always runs, `everything` of
/// the checkout.
pub(super) fn facts(
    everything: bool,
    listing: &Listing<'_>,
) -> Result<Vec<(String, String)>, Unkeyable> {
    match everything {
        true => listing.everything(until()),
        false => Ok(Vec::new()),
    }
}

impl Run<'_> {
    /// Sets what the run does with the passes of the targets that always run.
    pub fn with_always(mut self, always: Always) -> Self {
        self.always = always;
        self
    }

    /// Whether nothing vouches for what `target` reads, so that it runs each time.
    pub fn always_runs(&self, target: &str) -> bool {
        always_runs(self.loaded, target)
    }

    /// Whether a matching pass of `target` is only kept for a later gate, and answers nothing here.
    pub fn only_keeps(&self, target: &str) -> bool {
        self.always != Always::Answers && self.always_runs(target)
    }

    /// Starts invalidate only this checkout. A failure withdraws the target in all checkouts.
    pub(super) fn always_failed(&self, target: &str) -> VerdictKey {
        let keyed = KeyedRun {
            action: &[
                OsString::from("a target that always runs"),
                self.graph_root().as_os_str().to_owned(),
            ],
            settings: &[],
            environment: &[],
            configs: &[],
            inputs: &[],
            whole: None,
            facts: &[],
        };
        self.store.verdict_key(self.scope(), target, keyed)
    }
}

impl Snapshot {
    /// The fact of a target that always runs that moved between two looks.
    pub(super) fn moved_fact(&self, after: &Self) -> Option<&str> {
        let moved = |fact: &&(String, String)| {
            EVERYTHING.contains(&fact.0.as_str()) && !after.facts().contains(fact)
        };
        self.facts()
            .iter()
            .find(moved)
            .map(|(name, _)| name.as_str())
    }
}

/// The facts of [`fastgate_cache::declared::Listing::everything`] that a command can move.
const EVERYTHING: [&str; 3] = ["every listed file", "every ignored file", "Git's own state"];
