//! The passes of a target that sets `cache-inputs = "never"`.
//!
//! Nobody named what it reads, so no ordinary run reuses one. A gate that finds everything else
//! unchanged may, for a day: its key holds the whole checkout, the ignored files and Git's own
//! state with it. What lies outside, such as a service or a list on the network, no key can hold,
//! so the pass says only that the target was green a short while ago over these very files.

use super::snapshot::{Snapshot, until};
use super::{Run, VerdictKey};
use fastgate_cache::{Unkeyable, declared::Listing, ordinary::KeyedRun};
use fastgate_workspace::config::{Loaded, keys::target::CacheInputs};
use std::ffi::OsString;
use std::time::{Duration, SystemTime};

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

/// Whether a pass stored at `saved` still answers at `now`. One from the future says that a clock
/// was set, so its age is not known.
fn holds(saved: SystemTime, now: SystemTime) -> bool {
    now.duration_since(saved).is_ok_and(|age| age <= DAY)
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
    pub(super) fn only_keeps(&self, target: &str) -> bool {
        self.always != Always::Answers && self.always_runs(target)
    }

    /// The key that a failure of `target`, which always runs, is remembered under. It holds no
    /// file, so a red run in any checkout of the project ends every pass made before it.
    pub(super) fn always_failed(&self, target: &str) -> VerdictKey {
        let keyed = KeyedRun {
            action: &[OsString::from("a target that always runs")],
            settings: &[],
            environment: &[],
            configs: &[],
            inputs: &[],
            whole: None,
            facts: &[],
        };
        self.store.verdict_key(self.scope(), target, keyed)
    }

    /// Remembers that `target`, which always runs, was red.
    pub fn remember_always_failed(&self, target: &str) {
        self.store
            .remember_failure(&self.always_failed(target), self.run_id);
    }

    /// Why the pass that `key` finds no longer answers for `target`, when it always runs.
    pub(super) fn too_old(&self, target: &str, key: &VerdictKey) -> Option<String> {
        if !self.always_runs(target) {
            return None;
        }
        let saved = self.store.saved(key);
        let holds = saved.is_some_and(|saved| holds(saved, SystemTime::now()));
        (!holds).then(|| "the pass of a target that always runs is older than a day".to_owned())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_answers_for_a_day_to_the_second_and_never_from_the_future() {
        let saved = SystemTime::UNIX_EPOCH + Duration::from_hours(1_000);
        let second = Duration::from_secs(1);
        for (now, still) in [
            (saved, true),
            (saved + DAY, true),
            (saved + DAY + second, false),
            (saved - second, false),
        ] {
            assert_eq!(holds(saved, now), still, "{now:?}");
        }
    }
}
