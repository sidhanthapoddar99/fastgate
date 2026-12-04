//! Test-target lookup checks the live tree before taking a grant.

mod files;
mod recipe;
mod writer;

use super::{
    Hit, Pending, Plan,
    lookup::{Credit, Source},
};
use crate::commands::run::machine::Work;
use crate::commands::worktree_cache::{Draw, Recipe as Hedge};
use crate::frame::spec::Outcome;
use fastgate_cache::{declared::SelectionMemo, ordinary::PassCounts};
use fastgate_config::{Loaded, global::CacheTree};
use fastgate_home::{Area, Home};
use fastgate_passes::Checkout;
use fastgate_reuse::{Lookup, Unit};
use fastgate_run::process::stable_temp::StableTemp;
use fastgate_tree::{Digest, Lane};
use std::{collections::BTreeMap, num::NonZeroUsize, time::Duration};

pub(in crate::commands::run) use writer::speculative_files;
pub(in crate::commands::run::machine::jobs) use writer::{Resources, Session};

pub(in crate::commands::run) fn enabled(loaded: &Loaded) -> bool {
    loaded.cache_tree() == CacheTree::On
}

pub(super) struct TreeHit {
    pub(super) validate: Duration,
    pub(super) lane: Lane,
    pub(super) recipes: Vec<Hedge>,
    strong: Option<Digest>,
    pub(super) speculative: Vec<String>,
}

pub(super) fn lookup(source: &Source<'_, '_>, target: &str, part: Option<&str>) -> Plan {
    if part.is_some() {
        return unavailable("a part does not have a whole-target recording");
    }
    if files::enabled_for(source.work.loaded, target) {
        return files::lookup(source, target);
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
                tree_sample: credit
                    .tree
                    .as_ref()
                    .and_then(|tree| tree.recipes.first().copied().map(Hedge::sampled)),
                ..Pending::default()
            }),
            Err(why) => unavailable(why),
        },
        Err(why) => miss(why),
    }
}

fn sampled(source: &Source<'_, '_>, credit: &Credit) -> Result<bool, &'static str> {
    let Some(tree) = &credit.tree else {
        return Err("the test tree hit has no recipe key");
    };
    let mut rerun = false;
    for &recipe in &tree.recipes {
        rerun |= sample_key(source, recipe)?;
    }
    Ok(rerun)
}

fn sample_key(source: &Source<'_, '_>, recipe: Hedge) -> Result<bool, &'static str> {
    if let Some(selected) = source.work.tree_samples
        .and_then(|known| known.get(&recipe.weak))
        .and_then(|&prior| recipe.reuse_draw(prior))
    {
        return Ok(selected);
    }
    recipe.draw(source.rate?).map(|draw| draw.selected)
        .map_err(|_| "the test tree sample could not be drawn")
}

fn validate(
    source: &Source<'_, '_>,
    recipes: &[(&str, recipe::Prepared)],
) -> Result<Vec<Credit>, String> {
    let refs: Vec<_> = recipes
        .iter()
        .map(|(target, prepared)| (*target, prepared))
        .collect();
    validate_entries(source, &refs)?.into_iter().collect()
}

fn validate_entries(
    source: &Source<'_, '_>,
    recipes: &[(&str, &recipe::Prepared)],
) -> Result<Vec<Result<Credit, String>>, String> {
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
    let mut results: Vec<_> = (0..recipes.len()).map(|_| None).collect();
    let mut eligible = Vec::new();
    for (index, (target, prepared)) in recipes.iter().enumerate() {
        match entry(source, &store, target, prepared) {
            Ok((claim, facts, weak)) => eligible.push((index, claim, facts, weak)),
            Err(why) => results[index] = Some(Err(why)),
        }
    }
    let checkout = Checkout::of(first.roots.checkout()).map_err(|why| why.to_string())?;
    let units: Vec<_> = eligible
        .iter()
        .map(|(_, _, facts, weak)| Unit { weak: *weak, facts })
        .collect();
    let batch = fastgate_reuse::validate_batch(&store, &checkout, &first.roots, &units, 1)
        .map_err(|why| why.cause)?;
    if batch.units.len() != eligible.len() {
        return Err("the test tree lookup omitted targets".into());
    }
    for ((index, claim, _, _), result) in eligible.into_iter().zip(batch.units) {
        results[index] = Some(match result {
            Lookup::Hit(hit) => confirm_scratch(source, recipes[index].1, claim.as_ref())
                .and_then(|()| credit(recipes[index].0, *hit)),
            Lookup::Miss(why) => Err(why.to_string()),
        });
    }
    results
        .into_iter()
        .map(|result| result.ok_or_else(|| "the test tree lookup omitted a target".into()))
        .collect()
}

fn entry(
    source: &Source<'_, '_>,
    store: &fastgate_passes::Store,
    target: &str,
    prepared: &recipe::Prepared,
) -> Result<(Option<StableTemp>, fastgate_tree::Facts, Digest), String> {
    let claim = StableTemp::lookup(
        source.home.root(),
        prepared.roots.checkout(),
        &prepared.scratch_key,
    )
    .map_err(|why| format!("stable TMPDIR could not be verified: {why}"))?;
    if claim.as_ref().is_some_and(|claim| claim.path() != prepared.temp) {
        return Err("the stable TMPDIR changed after keying the target".into());
    }
    let facts = recipe::stable_facts(
        prepared.path_independent,
        claim.as_ref().map(StableTemp::root_identity),
    )?;
    let weak = store
        .weak_for_target(target, &prepared.recipe)
        .map_err(|why| why.cause)?;
    Ok((claim, facts, weak))
}

fn confirm_scratch(
    source: &Source<'_, '_>,
    prepared: &recipe::Prepared,
    claim: Option<&StableTemp>,
) -> Result<(), String> {
    if let Some(claim) = claim {
        return claim.check_empty().map_err(|why| {
            format!("stable TMPDIR could not be verified: {why}")
        });
    }
    match StableTemp::lookup(
        source.home.root(),
        prepared.roots.checkout(),
        &prepared.scratch_key,
    ) {
        Ok(None) => Ok(()),
        Ok(Some(_)) => Err("the stable TMPDIR appeared during pass validation".into()),
        Err(why) => Err(format!("stable TMPDIR could not be verified: {why}")),
    }
}

fn credit(target: &str, hit: fastgate_reuse::Hit) -> Result<Credit, String> {
    let count = hit.record.counts;
    let passed = usize::try_from(count.passed)
        .ok()
        .and_then(NonZeroUsize::new)
        .ok_or("the stored pass did not prove a passing case")?;
    let skipped = usize::try_from(count.skipped).map_err(|why| why.to_string())?;
    fastgate_queue::RunId::new(&hit.record.run).map_err(|why| why.cause)?;
    let speculative = if hit.record.run.starts_with("pregate-") {
        vec![hit.record.run.clone()]
    } else {
        Vec::new()
    };
    let recipe = Hedge::of(&hit);
    Ok(Credit {
        target: target.to_owned(),
        origin: hit.record.run,
        declared: false,
        counts: PassCounts { passed, skipped },
        tree: Some(TreeHit {
            recipes: vec![recipe],
            strong: Some(hit.record.key),
            validate: hit.validate_time,
            speculative,
            lane: hit.lane,
        }),
    })
}

/// An all-hit run returns before opening its invocation, report folder or timings.
pub(in crate::commands::run) fn early(
    home: &Home,
    work: &Work<'_>,
    samples: &mut BTreeMap<Digest, Draw>,
) -> Option<Outcome> {
    if !enabled(work.loaded) || !work.result_reuse || work.picked.targets.is_empty() {
        return None;
    }
    let memo = SelectionMemo::default();
    let source = Source::worker(work, home, &memo);
    let hits = batch(&source).ok()?;
    let mut chosen = BTreeMap::new();
    for credit in &hits {
        for &recipe in &credit.tree.as_ref()?.recipes {
            chosen.insert(recipe.weak, recipe.draw(source.rate.ok()?).ok()?);
        }
    }
    if chosen.values().any(|draw| draw.selected) {
        *samples = chosen;
        return None;
    }
    for origin in hits.iter().flat_map(Credit::speculative_origins) {
        fastgate_status::insights::speculation::notify_hit(home, work.project, origin);
    }
    fastgate_status::insights::speculation::notify_cross_checkout(
        home, work.project, hits.iter().map(Credit::cross_checkout_credits).sum(),
    );
    Some(batch_outcome(&source, &hits))
}

pub(in crate::commands::run) fn batch(source: &Source<'_, '_>) -> Result<Vec<Credit>, String> {
    let mut recipes = Vec::new();
    let mut groups = Vec::new();
    for target in &source.work.picked.targets {
        let inventory = if files::enabled_for(source.work.loaded, target) {
            let inventory = crate::commands::run::per_file::inventory(source.work.loaded, target)?;
            if inventory.is_empty() {
                return Err("a selected per-file target has no tracked test files".into());
            }
            recipes.extend(
                files::prepare(source, target, &inventory)?
                    .into_iter()
                    .map(|prepared| (target.as_str(), prepared)),
            );
            Some(inventory)
        } else {
            recipes.push((target.as_str(), recipe::prepare(source, target)?));
            None
        };
        groups.push((target, inventory));
    }
    let mut hits = validate(source, &recipes)?.into_iter();
    groups
        .into_iter()
        .map(|(target, inventory)| {
            if let Some(inventory) = inventory {
                files::unchanged_inventory(source, target, &inventory)?;
                files::group(hits.by_ref().take(inventory.len()).collect())
            } else {
                hits.next()
                    .ok_or_else(|| "the test tree lookup omitted a target".into())
            }
        })
        .collect()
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
