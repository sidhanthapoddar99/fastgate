//! Decide a test target's reuse from the ordinary results store, with no queue job.
//!
//! The suite worker and a caller that credits without running share this one decision. A pass in
//! this store is keyed by declared or traced inputs under a portable checkout root, with no
//! certificate that the verdict depends on nothing else, so a credit from it is always operational.

use super::{Hit, Pending, Plan, Recording, prepare};
use crate::commands::run::machine::Work;
use crate::commands::run::ordinary_cache::{LANE, ambient_environment, reused};
use crate::runview::cache::{Decision, Note};
use fastgate_cache::declared::SelectionMemo;
use fastgate_cache::ordinary::{Lookup, PassCounts, SampleRate};
use fastgate_home::Home;
use std::borrow::Cow;
use std::ffi::OsString;
use std::time::{Duration, Instant};

/// Who asks, which decides what a look-up may use and write.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::commands::run) enum Caller {
    /// A suite worker. It can check a proof under its job's grant, and it keeps the stat memo a
    /// hit learned so the next check hashes less.
    Worker,
    /// A caller that credits without a queue job. It has no grant, so a proof keyed by the admitted
    /// environment misses, and its hit writes nothing under the home.
    Batch,
}

/// What a look-up reads: the run, fastgate's home, the inventory memo shared by its targets, and
/// the process environment a target without a strict environment is keyed with.
pub(in crate::commands::run) struct Source<'a, 'run> {
    pub(super) work: &'a Work<'run>,
    pub(super) home: &'a Home,
    pub(super) memo: &'a SelectionMemo,
    pub(super) caller: Caller,
    pub(super) rate: Result<SampleRate, &'static str>,
    pub(super) ambient: Vec<(OsString, OsString)>,
}

impl<'a, 'run> Source<'a, 'run> {
    /// A suite worker keys with the environment it runs in.
    pub(super) fn worker(work: &'a Work<'run>, home: &'a Home, memo: &'a SelectionMemo) -> Self {
        let ambient = if super::tree::enabled(work.loaded) {
            crate::commands::run::ordinary_cache::tree_environment().collect()
        } else {
            ambient_environment().collect()
        };
        Self::new(work, home, memo, Caller::Worker, ambient)
    }

    /// A caller with no queue job keys with `ambient`, the environment the suite lane's worker
    /// will see, filtered by `keyed_environment`, because a pass is keyed by that worker's
    /// environment and not the caller's: the launcher gives the worker its own temporary folder,
    /// and the lane's lease sets its slot list.
    pub(in crate::commands::run) fn batch(
        work: &'a Work<'run>,
        home: &'a Home,
        memo: &'a SelectionMemo,
        ambient: Vec<(OsString, OsString)>,
    ) -> Self {
        Self::new(work, home, memo, Caller::Batch, ambient)
    }

    pub(in crate::commands::run) fn without_sampling(mut self) -> Self {
        self.rate = Ok(SampleRate::from_basis_points(0).expect("zero is a valid sample rate"));
        self
    }

    fn new(
        work: &'a Work<'run>,
        home: &'a Home,
        memo: &'a SelectionMemo,
        caller: Caller,
        ambient: Vec<(OsString, OsString)>,
    ) -> Self {
        Self {
            work,
            home,
            memo,
            caller,
            rate: crate::commands::run::ordinary_cache::sample_rate(),
            ambient,
        }
    }
}

/// A verified pass for one whole target.
pub(in crate::commands::run) struct Credit {
    pub(super) target: String,
    pub(super) origin: String,
    pub(super) declared: bool,
    pub(super) counts: PassCounts,
    pub(super) tree: Option<super::tree::TreeHit>,
}

impl Credit {
    pub(in crate::commands::run) fn single_pass(&self) -> bool {
        self.counts.passed.get() == 1 && self.counts.skipped == 0
    }

    pub(in crate::commands::run) fn tree_credit(
        &self,
    ) -> Option<(
        &str,
        &[crate::commands::worktree_cache::Recipe],
        Duration,
        &fastgate_tree::Lane,
    )> {
        let tree = self.tree.as_ref()?;
        Some((
            &self.target,
            &tree.recipes,
            tree.validate,
            &tree.lane,
        ))
    }

    pub(in crate::commands::run) fn cross_checkout_credits(&self) -> usize {
        self.tree.iter().flat_map(|tree| &tree.recipes)
            .filter(|recipe| recipe.cross_key.is_some()).count()
    }

    pub(in crate::commands::run) fn speculative_origins(&self) -> impl Iterator<Item = &str> {
        self.tree
            .iter()
            .flat_map(|tree| tree.speculative.iter().map(String::as_str))
    }

    /// The cache row a run shows for this target.
    pub(in crate::commands::run) fn note(&self) -> Note<'_> {
        let label = if self.tree.is_some() {
            "tree"
        } else if self.declared {
            "declared"
        } else {
            "verified"
        };
        Note {
            target: &self.target,
            decision: Decision::Hit,
            cross_checkout_credits: self.cross_checkout_credits(),
            why: Cow::Owned(match &self.tree {
                Some(tree) if tree.recipes.len() > 1 => {
                    format!("reused {} verified file passes", tree.recipes.len())
                }
                _ => reused(label, &self.origin),
            }),
        }
    }
}

/// The decision for a caller with no queue job.
pub(in crate::commands::run) enum Answer {
    /// The target is credited from its stored pass, checked in `validate`.
    Hit {
        credit: Credit,
        lane: &'static str,
        validate: Duration,
    },
    /// The target must run. A sampled pass names its origin, because the run that follows is that
    /// sample: a caller that hands the target on must not let the next look-up draw again.
    Miss {
        why: String,
        sampled: Option<String>,
    },
}

/// Decide one whole target for a caller with no queue job. It reads the store and the checkout,
/// and writes nothing.
pub(in crate::commands::run) fn answer(source: &Source<'_, '_>, target: &str) -> Answer {
    let started = Instant::now();
    match lookup(source, target, None) {
        Plan::Hit(hit) => {
            let validate = hit
                .credit
                .tree
                .as_ref()
                .map_or_else(|| started.elapsed(), |tree| tree.validate);
            Answer::Hit {
                credit: hit.credit,
                lane: LANE,
                validate,
            }
        }
        Plan::Run(pending) => pending.answer(),
    }
}

/// The one decision for a target or one of its parts.
pub(super) fn lookup(source: &Source<'_, '_>, target: &str, part: Option<&str>) -> Plan {
    if !source.work.result_reuse {
        return Plan::Run(Pending::default());
    }
    if let Some(why) = source.work.loaded.fresh_test_reason(target) {
        return unkeyable(why.into());
    }
    if super::tree::enabled(source.work.loaded) {
        return super::tree::lookup(source, target, part);
    }
    match prepare::prepare(source, target, part) {
        Ok((record, lookup)) => decide(target, record, lookup),
        Err(why) => unkeyable(why),
    }
}

fn decide(target: &str, mut record: Recording, lookup: Lookup) -> Plan {
    match lookup {
        Lookup::Hit(origin) => {
            let Some(counts) = record.results.pass_counts(&record.selector, &origin) else {
                return unkeyable("the passing result's case counts could not be verified".into());
            };
            let credit = Credit {
                target: target.into(),
                origin,
                declared: record.declared.is_some(),
                counts,
                tree: None,
            };
            record.miss = Some("another part could not be reused".into());
            Plan::Hit(Hit {
                credit,
                fallthrough: Pending::recording(record),
            })
        }
        Lookup::Sample(origin) => {
            record.sampled = Some(origin);
            Plan::Run(Pending::recording(record))
        }
        Lookup::Miss(why) => {
            record.miss = Some(why);
            Plan::Run(Pending::recording(record))
        }
        Lookup::Disabled => {
            unkeyable("a sampled verdict disagreed, so the target's cache is disabled".into())
        }
    }
}

fn unkeyable(why: String) -> Plan {
    Plan::Run(Pending {
        note: Some(why),
        ..Pending::default()
    })
}

impl Pending {
    fn recording(record: Recording) -> Self {
        Self {
            record: Some(record),
            ..Self::default()
        }
    }

    fn answer(self) -> Answer {
        let (why, sampled) = match (self.note, self.record) {
            (Some(why), _) => (why, None),
            (None, Some(record)) => match record.sampled {
                Some(origin) => (format!("sampled for a rerun of run {origin}"), Some(origin)),
                None => (record.miss.unwrap_or_else(|| "cache miss".into()), None),
            },
            (None, None) => (
                self.tree
                    .unwrap_or_else(|| "result reuse is off for this run".into()),
                None,
            ),
        };
        Answer::Miss { why, sampled }
    }
}

#[cfg(test)]
mod tests;
