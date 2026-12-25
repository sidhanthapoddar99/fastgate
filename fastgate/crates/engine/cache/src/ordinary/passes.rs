//! The one place that decides about the passes of a project's targets. A run, a lint, a type check
//! and a gate all ask here, and nothing outside can read or write a pass, because its record is
//! private to this module.
//!
//! - [`Passes::look_up`] finds the pass under a key, and [`Passes::accept`] says at the end of a look
//!   whether that pass answers.
//! - [`Passes::store`] keeps the pass that a run proved, and [`Passes::may_store`] says before the
//!   work for it whether it would.
//! - [`Passes::block`] gives an attempt the block that ends the older passes if the attempt is killed.
//! - [`Passes::start`] and [`Passes::fail`] mark the start and the red end of a target, which end the
//!   passes from before them. [`Results::end_all`] marks an end over files that nobody knows.
//! - [`Results::take_back`] deletes every pass of a target.
//! - [`withdraw`] is the way out where a failure cannot be written down.
//!
//! The marks of a target stand in the key of each of its passes, as [`Passes::since_failure`] put
//! them there. Whether one came since then is asked in `accept` and in `store`, so no caller can
//! forget it. Both ask it in one step with the lock of the store, which whoever ends a pass has
//! alone. So an end comes before that step and counts, or after it and finds the pass.

mod aged;
mod blocks;
mod lookup;
mod marks;
mod record;
mod take_back;
mod upkeep;
mod withdraw;

pub use aged::Aged;
pub use blocks::Block;
pub(crate) use lookup::verify_artifacts;
pub use lookup::{BoundLookup, Lookup};
pub(super) use record::Made;
pub use take_back::{Distrust, Why};

#[cfg(target_os = "linux")]
pub(crate) use take_back::remembered;
pub(crate) use upkeep::{clean as clean_marks, only_copy};

use super::{
    Attempt, Cases, Results, SampleRate, VerdictKey, VerdictPass, checkout_id, of_the_system,
    unavailable,
};
use crate::Unkeyable;
use crate::declared::Stamps;
use crate::input::InputStamp;
use crate::maintenance::automatic::PASS;
use crate::maintenance::{LockMode, with_ordinary};
use fastgate_store::{Home, ProjectId};
use record::{Receipt, VerdictEvidence};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// The passes of a project, for the decisions of one run in one checkout.
#[derive(Clone, Copy)]
pub struct Passes<'a> {
    store: &'a Results,
    root: &'a Path,
    /// The name that the run's marks bear.
    run: &'a str,
}

/// The two keys of a target over one state of its files.
#[derive(Clone, Copy)]
pub struct PassKeys<'k> {
    /// What a pass lies under. It holds the marks that were there when it was made.
    pub pass: &'k VerdictKey,
    /// What a failure is remembered under.
    pub failed: &'k VerdictKey,
}

/// The checkouts that a call is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Within {
    /// The one that the run is in.
    Checkout,
    /// Every one of the project.
    Project,
}

/// Why a run may not keep a pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotStored {
    /// The target was red in the same run over the same files.
    RedHere,
    /// It was red in another run since the look that made the key, it started again, or all its
    /// passes ended.
    Ended,
    /// It reuses nothing, or the store cannot be written.
    Unwritten(Unkeyable),
}

impl NotStored {
    /// What the target's note says of it.
    pub fn why(&self) -> &'static str {
        match self {
            Self::RedHere => "the target was red once in this run, so its pass is not stored",
            Self::Ended => {
                "the target was red elsewhere or started again while it ran, so its pass is not stored"
            }
            Self::Unwritten(_) => "the pass could not be stored",
        }
    }
}

/// Why an older pass of a target can come back after a failure that a run told. The run goes on, and
/// says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outlives {
    /// Nothing could be written and nothing deleted, such as on a disk that became read-only.
    NothingWorked,
    /// The failure is written down and counts for everyone, but the disk may not hold it yet.
    PowerCut,
}

impl Outlives {
    /// What the run says of it for `target`.
    pub fn why(self, target: &str) -> String {
        match self {
            Self::NothingWorked => format!("an older pass of `{target}` could not be withdrawn"),
            Self::PowerCut => format!(
                "the failure of `{target}` is written down, but the disk did not confirm it"
            ),
        }
    }
}

impl Results {
    /// The passes as the run `run` in the checkout at `root` decides about them.
    pub fn passes<'a>(&'a self, root: &'a Path, run: &'a str) -> Passes<'a> {
        Passes {
            store: self,
            root,
            run,
        }
    }

    /// Whether anything may answer a run of `project`, so that a first run hashes nothing to look for
    /// it: a stored pass, or its run graph where that decides.
    pub fn holds_a_pass(home: &Home, project: &ProjectId) -> bool {
        let folder = Self::open_read_only(home, project).map(|results| results.folder);
        let entries = folder
            .ok()
            .and_then(|folder| std::fs::read_dir(folder).ok());
        entries
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with(PASS))
            || crate::graph::may_answer(home, project)
    }
}

impl Passes<'_> {
    /// Finds the pass under `key` that a checkout of `made` stored, and checks what it recorded
    /// beside its key. `stamps` holds the looks at the compiled files among that. The answer counts
    /// once [`Self::accept`] took it.
    pub fn look_up(
        &self,
        key: &VerdictKey,
        made: Within,
        stamps: &Stamps,
        sample: SampleRate,
    ) -> BoundLookup<VerdictPass> {
        let saved = self
            .store
            .receipt(&key.selector)
            .filter(|row| row.verdict.target == key.target && self.is_of(made, row));
        // The selector was made from the inputs, so a record under it is a pass over the same ones.
        let candidate = lookup::verified_receipt(saved, self.root, stamps);
        let candidate = candidate.and_then(|found| match self.store.takes_blocks() {
            true => Ok(found),
            false => Err(NO_BLOCKS.to_owned()),
        });
        self.store.bind_lookup(&key.target, candidate, |row| {
            let evidence = VerdictPass {
                origin: row.run_id,
                counts: row.counts,
                cases: Cases {
                    exact: row.verdict.cases,
                    steady: row.verdict.steady,
                },
                names: row.verdict.names,
                left_over: row.verdict.left_over,
            };
            if sample.choose() {
                Lookup::Sample(evidence)
            } else {
                Lookup::Hit(evidence)
            }
        })
    }

    /// Whether the pass under `keys`, which the look of `attempt` found, answers at its end: it is
    /// still that one, of a checkout of `made`, the target still reuses passes, each compiled file
    /// that the pass recorded is the same on the second look, whose stamps `stamps` holds, and
    /// nothing ended the pass meanwhile. Gives those files.
    ///
    /// Another run can store its own pass under the key between the two looks. Its files say nothing
    /// of the cases that the first look read.
    pub fn accept(
        &self,
        attempt: &Attempt,
        keys: PassKeys<'_>,
        made: Within,
        stamps: &Stamps,
    ) -> Result<Vec<InputStamp>, String> {
        const GONE: &str =
            "the pass was deleted during the lookup, or the target's reuse was turned off";
        let receipt = self.store.receipt(&keys.pass.selector).ok_or(GONE)?;
        if !self.is_of(made, &receipt) {
            return Err("the pass belongs to a different checkout".into());
        }
        if attempt.found != Some(receipt.made()) {
            return Err("another run stored the pass anew during the lookup".into());
        }
        let mut artifacts = receipt.artifacts;
        artifacts.retain(|stamp| stamp.key().1.is_compiled());
        // The files are read before the lock, because that can take long.
        lookup::verify_artifacts(self.root, stamps, artifacts.clone())?;
        self.locked(attempt, keys, |path| {
            if !path.is_file() {
                return Err(GONE);
            }
            let stands = self.stands(keys);
            stands
                .then_some(artifacts)
                .ok_or("a failure ended the pass during lookup")
        })
        .unwrap_or(Err(GONE))
        .map_err(str::to_owned)
    }

    /// Whether [`Self::store`] would keep a pass under `keys` now. A run asks before the work that a
    /// pass costs, and `store` asks again.
    pub fn may_store(&self, attempt: &Attempt, keys: PassKeys<'_>) -> Result<(), NotStored> {
        self.locked(attempt, keys, |_| self.not_ended(attempt, keys))?
    }

    /// Whether a result in the run graph may answer in the place of a pass at the end of the look of
    /// `attempt`: the target reuses results, a failure from here on can end them, and nothing did so
    /// since the look that made `keys`.
    pub fn may_answer(&self, attempt: &Attempt, keys: PassKeys<'_>) -> Result<(), &'static str> {
        if !self.store.takes_blocks() {
            return Err(NO_BLOCKS);
        }
        self.may_store(attempt, keys).map_err(|why| match why {
            NotStored::RedHere | NotStored::Ended => "a failure ended the result during lookup",
            NotStored::Unwritten(_) => "the target's reuse was turned off during lookup",
        })
    }

    /// Keeps the pass `pass`, which a run proved for `keys`, with the `artifacts` beside its inputs
    /// that must still match before it answers.
    ///
    /// Another run can be red over the same files after this run's target began, or start it anew. A
    /// pass from before that must not stay behind, because the store can drop the older mark first.
    pub fn store(
        &self,
        attempt: &Attempt,
        keys: PassKeys<'_>,
        pass: VerdictPass,
        artifacts: Vec<InputStamp>,
    ) -> Result<(), NotStored> {
        let receipt = self.receipt_of(attempt, keys.pass, pass, artifacts)?;
        self.locked(attempt, keys, |path| {
            self.not_ended(attempt, keys)?;
            Ok(record::publish(path, receipt)?)
        })?
    }

    /// Runs `step` with the path of the pass under `keys`, unless the target of `attempt` reuses no
    /// passes. Nobody ends a pass before `step` is done.
    fn locked<T>(
        &self,
        attempt: &Attempt,
        keys: PassKeys<'_>,
        step: impl FnOnce(&Path) -> T,
    ) -> Result<T, NotStored> {
        attempt.check_store(self.store)?;
        let entry = self.store.entry(&keys.pass.selector);
        with_ordinary(&entry, LockMode::Shared, |path| {
            let marker = attempt.marker.file_name().expect("target marker name");
            let off = lookup::disabled(&path.with_file_name(marker));
            (!off).then(|| step(path)).ok_or_else(reuse_off)
        })
        .map_err(unavailable)?
    }

    /// The record of `pass` under `key`, whose `artifacts` are named from this checkout.
    fn receipt_of(
        &self,
        attempt: &Attempt,
        key: &VerdictKey,
        pass: VerdictPass,
        artifacts: Vec<InputStamp>,
    ) -> Result<Receipt, Unkeyable> {
        let physical = fastgate_base::path::canonical(self.root).map_err(unavailable)?;
        let artifacts: Vec<_> = artifacts
            .into_iter()
            .map(|input| input.relative_to(self.root).relative_to(&physical))
            .collect();
        let artifact_checkout = artifacts
            .iter()
            .any(|stamp| {
                let (path, kind) = stamp.key();
                kind.is_compiled() && path.is_absolute() && !of_the_system(path, &physical)
            })
            .then(|| checkout_id(&physical));
        Ok(Receipt {
            selector: key.selector.clone(),
            run_id: pass.origin,
            saved: SystemTime::now().max(UNIX_EPOCH),
            artifacts,
            counts: pass.counts,
            checkout: checkout_id(&physical),
            artifact_checkout,
            verdict: VerdictEvidence {
                target: attempt.target.clone(),
                cases: pass.cases.exact,
                steady: pass.cases.steady,
                names: pass.names,
                left_over: pass.left_over,
            },
        })
    }

    /// The one question behind every pass that is kept: did the target fail, start or lose all its
    /// passes since the look that made the key? A failure that found no room for its mark ended the
    /// era of the store.
    fn not_ended(&self, attempt: &Attempt, keys: PassKeys<'_>) -> Result<(), NotStored> {
        if self.failed_here(keys.failed) {
            return Err(NotStored::RedHere);
        }
        let Some(began) = &attempt.era else {
            return Err(Unkeyable::new("the store of passes took no new file".into()).into());
        };
        let stands = self.store.era().as_ref() == Some(began) && self.stands(keys);
        stands.then_some(()).ok_or(NotStored::Ended)
    }

    /// Whether a checkout of `made` stored the pass of `receipt`.
    fn is_of(&self, made: Within, receipt: &Receipt) -> bool {
        made == Within::Project
            || fastgate_base::path::canonical(self.root)
                .is_ok_and(|root| checkout_id(&root) == receipt.checkout)
    }
}

impl From<Unkeyable> for NotStored {
    fn from(why: Unkeyable) -> Self {
        Self::Unwritten(why)
    }
}

/// Why no pass answers from a store in which no block can be placed.
const NO_BLOCKS: &str =
    "the store of passes takes no new file, so a failure could not end a pass there";

fn reuse_off() -> NotStored {
    Unkeyable::new("the target's results cache is disabled".into()).into()
}

#[cfg(test)]
mod tests;
