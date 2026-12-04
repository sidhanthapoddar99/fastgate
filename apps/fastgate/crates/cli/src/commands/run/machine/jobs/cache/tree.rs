//! Test-target lookup checks the live tree before taking a grant.

mod recipe;
pub(in crate::commands::run::machine::jobs) mod rust_lookup;
mod writer;
pub(in crate::commands::run::machine::jobs) use rust_lookup::Authorization;

use super::{
    Hit, Pending, Plan,
    lookup::{Credit, Source},
};
use crate::commands::run::machine::Work;
use crate::frame::spec::Outcome;
use fastgate_cache::{declared::SelectionMemo, ordinary::PassCounts};
use fastgate_config::{Loaded, global::CacheTree};
use fastgate_home::{Area, Home};
use fastgate_passes::Checkout;
use fastgate_reuse::{Lookup, Unit};
use fastgate_run::process::stable_temp::StableTemp;
use fastgate_tree::Digest;
use std::{collections::BTreeMap, num::NonZeroUsize, time::Duration};

pub(in crate::commands::run::machine::jobs) use writer::{Resources, Session};

pub(in crate::commands::run) fn enabled(loaded: &Loaded) -> bool {
    loaded.cache_tree() == CacheTree::On
}

pub(super) struct TreeHit {
    pub(super) validate: Duration,
    pub(super) weak: Digest,
}

pub(super) fn lookup(source: &Source<'_, '_>, target: &str, part: Option<&str>) -> Plan {
    if part.is_some() {
        return unavailable("a part does not have a whole-target recording");
    }
    if is_rust(source, target) {
        return rust_lookup(source, target);
    }
    let prepared = match recipe::prepare(source, target) {
        Ok(prepared) => prepared,
        Err(why) => return unavailable(why),
    };
    match validate(source, &[(target, prepared)]).and_then(|mut credits| {
        credits
            .pop()
            .ok_or("the test lookup returned no decision".into())
    }) {
        Ok(credit) => match sampled(source, &credit) {
            Ok(false) => Plan::Hit(Hit {
                credit,
                fallthrough: Pending::default(),
            }),
            Ok(true) => Plan::Run(Pending {
                tree: Some(format!("sampled for a rerun of {}", credit.origin)),
                tree_sample: credit.tree.as_ref().map(|tree| tree.weak.0),
                ..Pending::default()
            }),
            Err(why) => unavailable(why),
        },
        Err(why) => miss(why),
    }
}

fn rust_lookup(source: &Source<'_, '_>, target: &str) -> Plan {
    if let Err(why) = recipe::rust::prepare(source, target) {
        return unavailable(why);
    }
    let pending = |why: String| Pending {
        tree: Some(why),
        rust_cases: true,
        ..Pending::default()
    };
    match rust_lookup::assess(source, target) {
        Ok(Some(rust_lookup::Assessed::AllHit {
            weak,
            origin,
            passed,
            validate,
        })) => {
            let credit = rust_credit(target, weak, origin, passed, validate);
            match sampled(source, &credit) {
                Ok(false) => Plan::Hit(Hit {
                    credit,
                    fallthrough: pending("the Rust inventory must run fresh".into()),
                }),
                Ok(true) => Plan::Run(pending(format!("sampled for a rerun of {}", credit.origin))),
                Err(why) => Plan::Run(pending(why.into())),
            }
        }
        Ok(Some(rust_lookup::Assessed::Subset(authorization))) => Plan::Run(Pending {
            rust_cut: Some(authorization),
            ..pending("the Rust case tree has inputs to retest".into())
        }),
        Ok(None) => Plan::Run(pending(
            "no complete Rust case tree could be credited".into(),
        )),
        Err(why) => Plan::Run(pending(why)),
    }
}

fn is_rust(source: &Source<'_, '_>, target: &str) -> bool {
    matches!(
        source
            .work
            .loaded
            .config
            .runs
            .get(target)
            .map(|run| &run.kind),
        Some(fastgate_config::RunKind::Nextest(_))
    )
}

fn rust_credit(
    target: &str,
    weak: Digest,
    origin: String,
    passed: NonZeroUsize,
    validate: Duration,
) -> Credit {
    Credit {
        target: target.to_owned(),
        origin,
        declared: false,
        counts: PassCounts { passed, skipped: 0 },
        tree: Some(TreeHit { weak, validate }),
    }
}

fn sampled(source: &Source<'_, '_>, credit: &Credit) -> Result<bool, &'static str> {
    let key = credit
        .tree
        .as_ref()
        .ok_or("the test tree hit has no recipe key")?
        .weak;
    if let Some(&selected) = source.work.tree_samples.and_then(|known| known.get(&key)) {
        return Ok(selected);
    }
    source
        .rate?
        .sample()
        .map_err(|_| "the test tree sample could not be drawn")
}

fn validate(
    source: &Source<'_, '_>,
    recipes: &[(&str, recipe::Prepared)],
) -> Result<Vec<Credit>, String> {
    let Some((_, first)) = recipes.first() else {
        return Ok(Vec::new());
    };
    if recipes
        .iter()
        .any(|(_, prepared)| prepared.roots != first.roots)
    {
        return Err("the test targets require different root maps".into());
    }
    let store = fastgate_reuse::open_existing_store(source.home, source.work.project)
        .map_err(|why| why.cause)?
        .ok_or("no test tree has been recorded yet")?;
    let scratch = recipes
        .iter()
        .map(|(target, prepared)| {
            let claim = StableTemp::existing(source.home.root(), prepared.roots.checkout(), target)
                .map_err(|why| format!("stable TMPDIR could not be verified: {why}"))?;
            if claim.path() != prepared.temp {
                return Err("the stable TMPDIR changed after keying the target".into());
            }
            Ok(claim)
        })
        .collect::<Result<Vec<_>, String>>()?;
    let checkout = Checkout::of(first.roots.checkout()).map_err(|why| why.to_string())?;
    let facts = scratch
        .iter()
        .map(|claim| recipe::stable_facts(claim.root_identity()))
        .collect::<Result<Vec<_>, _>>()?;
    let units = recipes
        .iter()
        .zip(&facts)
        .map(|((target, prepared), facts)| {
            let weak = store
                .weak_for_target(target, &prepared.recipe)
                .map_err(|why| why.cause)?;
            Ok(Unit { weak, facts })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let batch = fastgate_reuse::validate_batch(&store, &checkout, &first.roots, &units, 1)
        .map_err(|why| why.cause)?;
    for claim in &scratch {
        claim
            .check_empty()
            .map_err(|why| format!("stable TMPDIR could not be verified: {why}"))?;
    }
    if batch.units.len() != recipes.len() {
        return Err("the test tree lookup omitted targets".into());
    }
    recipes
        .iter()
        .zip(batch.units)
        .map(|((target, _), result)| match result {
            Lookup::Hit(hit) => credit(target, *hit),
            Lookup::Miss(why) => Err(why.to_string()),
        })
        .collect()
}

fn credit(target: &str, hit: fastgate_reuse::Hit) -> Result<Credit, String> {
    let count = hit.record.counts;
    let passed = usize::try_from(count.passed)
        .ok()
        .and_then(NonZeroUsize::new)
        .ok_or("the stored pass did not prove a passing case")?;
    let skipped = usize::try_from(count.skipped).map_err(|why| why.to_string())?;
    fastgate_queue::RunId::new(&hit.record.run).map_err(|why| why.cause)?;
    Ok(Credit {
        target: target.to_owned(),
        origin: hit.record.run,
        declared: false,
        counts: PassCounts { passed, skipped },
        tree: Some(TreeHit {
            weak: hit.record.weak,
            validate: hit.validate_time,
        }),
    })
}

/// An all-hit run returns before opening its invocation, report folder or timings.
pub(in crate::commands::run) fn early(
    home: &Home,
    work: &Work<'_>,
    samples: &mut BTreeMap<Digest, bool>,
) -> Option<Outcome> {
    if !enabled(work.loaded) || !work.result_reuse || work.picked.targets.is_empty() {
        return None;
    }
    let memo = SelectionMemo::default();
    let source = Source::worker(work, home, &memo);
    let hits = batch(&source).ok()?;
    let mut chosen = BTreeMap::new();
    for credit in &hits {
        let key = credit.tree.as_ref()?.weak;
        chosen.insert(key, sampled(&source, credit).ok()?);
    }
    if chosen.values().any(|&selected| selected) {
        *samples = chosen;
        return None;
    }
    Some(batch_outcome(&source, &hits))
}

pub(in crate::commands::run) fn batch(source: &Source<'_, '_>) -> Result<Vec<Credit>, String> {
    let mut command_recipes = Vec::new();
    let mut hits = Vec::new();
    for (position, target) in source.work.picked.targets.iter().enumerate() {
        if !is_rust(source, target) {
            command_recipes.push((
                position,
                (target.as_str(), recipe::prepare(source, target)?),
            ));
            continue;
        }
        let Some(rust_lookup::Assessed::AllHit {
            weak,
            origin,
            passed,
            validate,
        }) = rust_lookup::assess(source, target)?
        else {
            return Err("the Rust inventory needs a fresh test run".into());
        };
        hits.push((
            position,
            rust_credit(target, weak, origin, passed, validate),
        ));
    }
    let (positions, recipes): (Vec<_>, Vec<_>) = command_recipes.into_iter().unzip();
    hits.extend(positions.into_iter().zip(validate(source, &recipes)?));
    hits.sort_unstable_by_key(|(position, _)| *position);
    Ok(hits.into_iter().map(|(_, credit)| credit).collect())
}

pub(in crate::commands::run) fn batch_outcome(source: &Source<'_, '_>, hits: &[Credit]) -> Outcome {
    let root = source
        .home
        .path(Area::Runs)
        .join(source.work.project.folder_name());
    super::report::group_outcome(source.work, &root, hits)
}

fn miss(why: impl Into<String>) -> Plan {
    Plan::Run(Pending {
        tree: Some(why.into()),
        ..Pending::default()
    })
}

fn unavailable(why: impl Into<String>) -> Plan {
    Plan::Run(Pending {
        note: Some(why.into()),
        ..Pending::default()
    })
}
