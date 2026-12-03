//! Test-target lookup checks the live tree before taking a grant.

mod recipe;
mod writer;

use super::{Hit, Pending, Plan, lookup::{Credit, Source}};
use crate::commands::run::machine::Work;
use crate::frame::spec::Outcome;
use fastgate_cache::{declared::SelectionMemo, ordinary::PassCounts};
use fastgate_config::{Loaded, global::CacheTree};
use fastgate_home::{Area, Home};
use fastgate_passes::Checkout;
use fastgate_reuse::{Lookup, Unit};
use fastgate_tree::Digest;
use std::num::NonZeroUsize;
use std::time::Duration;

pub(in crate::commands::run::machine::jobs) use writer::{Resources, Session};

pub(in crate::commands::run) fn enabled(loaded: &Loaded) -> bool {
    loaded.cache_tree() == CacheTree::On
}

pub(super) struct TreeHit {
    pub(super) validate: Duration,
    weak: Digest,
}

pub(super) fn lookup(source: &Source<'_, '_>, target: &str, part: Option<&str>) -> Plan {
    if part.is_some() {
        return unavailable("a part does not have a whole-target recording");
    }
    let prepared = match recipe::prepare(source, target) {
        Ok(prepared) => prepared,
        Err(why) => return unavailable(why),
    };
    if source.work.tree_sample.is_some() {
        return miss("sampled for a fresh tree verdict");
    }
    match credit(source, target, &prepared) {
        Ok(credit) => match source.rate.and_then(|rate| rate.sample().map_err(|_| "the sample could not be drawn")) {
            Ok(false) => Plan::Hit(Hit { credit, fallthrough: Pending::default() }),
            Ok(true) => miss(format!("sampled for a rerun of {}", credit.origin)),
            Err(why) => unavailable(why),
        },
        Err(why) => miss(why),
    }
}

fn credit(source: &Source<'_, '_>, target: &str, prepared: &recipe::Prepared) -> Result<Credit, String> {
    let store = fastgate_reuse::open_existing_store(source.home, source.work.project)
        .map_err(|why| why.cause)?.ok_or("no test tree has been recorded yet")?;
    let checkout = Checkout::of(prepared.roots.checkout()).map_err(|why| why.to_string())?;
    let weak = store.weak_for_target(target, &prepared.recipe).map_err(|why| why.cause)?;
    let unit = Unit { weak, facts: &prepared.facts };
    let batch = fastgate_reuse::validate_batch(&store, &checkout, &prepared.roots, &[unit], 1)
        .map_err(|why| why.cause)?;
    match batch.units.into_iter().next() {
        Some(Lookup::Hit(hit)) => {
            let count = hit.record.counts;
            let passed = usize::try_from(count.passed).ok().and_then(NonZeroUsize::new)
                .ok_or("the stored pass did not prove a passing case")?;
            let skipped = usize::try_from(count.skipped).map_err(|why| why.to_string())?;
            fastgate_queue::RunId::new(&hit.record.run).map_err(|why| why.cause)?;
            Ok(Credit {
                target: target.to_owned(),
                origin: hit.record.run,
                declared: false,
                counts: PassCounts { passed, skipped },
                tree: Some(TreeHit { weak, validate: hit.validate_time }),
            })
        }
        Some(Lookup::Miss(why)) => Err(why.to_string()),
        None => Err("the test tree lookup returned no decision".into()),
    }
}

/// A top-level single test can return before opening its invocation, report folder or timings.
pub(in crate::commands::run) fn early(home: &Home, work: &mut Work<'_>) -> Option<Outcome> {
    if !enabled(work.loaded) || !work.result_reuse {
        return None;
    }
    let [target] = work.picked.targets.as_slice() else { return None };
    let memo = SelectionMemo::default();
    let source = Source::worker(work, home, &memo);
    let prepared = recipe::prepare(&source, target).ok()?;
    let credit = credit(&source, target, &prepared).ok()?;
    match source.rate.ok()?.sample().ok()? {
        true => work.tree_sample = credit.tree.as_ref().map(|hit| hit.weak),
        false => {
            let dir = home.path(Area::Runs).join(work.project.folder_name()).join(&credit.origin);
            return Some(credit.outcome(work, &dir, None));
        }
    }
    None
}

fn miss(why: impl Into<String>) -> Plan {
    Plan::Run(Pending { tree: Some(why.into()), ..Pending::default() })
}

fn unavailable(why: impl Into<String>) -> Plan {
    Plan::Run(Pending { note: Some(why.into()), ..Pending::default() })
}
