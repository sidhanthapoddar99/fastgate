//! One finding per recipe that makes groups run again when none of the changed files was opened.
//!
//! Aggregates across all affected groups of a project by cause (recipe name), never once per
//! group. Measures critical-path wall time per run so parallel groups are never double-counted.

mod finding;
mod line;

pub use line::TargetAdvice;

use super::{Claim, Found, Part};
use crate::numbers::{millis, own_time, past_wait};
use crate::story::alone_at_the_end;
use fastgate_analytics::commands::{Command, TargetCost};
use fastgate_base::rerun_cause::RecipeCause;
use line::Obs;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// One recipe that caused one or more groups to run again on files they never opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnopenedCause {
    pub project: String,
    pub recipe: String,
    /// Affected groups, sorted by proven count descending, then name.
    pub targets: Vec<UnopenedTarget>,
    /// Runs in which at least one target was proven to open none of the changed files.
    pub proven_runs: usize,
    /// Runs in which this recipe caused at least one affected target to run again.
    pub total_runs: usize,
    /// Critical-path wall time (ms) the proven unnecessary runs added to their commands.
    pub wall_ms: u64,
    /// Sum of own target wall time (ms) across proven unnecessary target executions.
    pub target_ms: u64,
    /// How many of the proven runs had one of these unnecessary targets set the end of the run.
    pub set_end_runs: usize,
    /// Kept runs where the candidate `reads:` line(s) would have reused at least one pass.
    pub replay_runs: usize,
    /// Total kept runs examined for this recipe during dry-run replay.
    pub replay_kept: usize,
    /// Critical-path wall time (ms) the candidate `reads:` line(s) would have saved in replay.
    pub replay_saved_ms: u64,
    /// Human-readable recommendation (with `reads:` line or trim-recipe advice). Never claims safe.
    pub recommendation: String,
}

/// One group affected by an [`UnopenedCause`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnopenedTarget {
    pub target: String,
    pub proven_runs: usize,
    pub total_runs: usize,
    pub target_ms: u64,
    pub advice: TargetAdvice,
}

/// Per-recipe accumulator across runs of a single project.
struct Acc<'a> {
    targets: BTreeMap<&'a str, TargetAcc<'a>>,
    claims: Vec<Claim<'a>>,
    proven_runs: usize,
    total_runs: usize,
    target_time: Duration,
    set_end_runs: usize,
    latest_run: Option<(&'a Command, &'a str)>,
}

impl Default for Acc<'_> {
    fn default() -> Self {
        Self {
            targets: BTreeMap::new(),
            claims: Vec::new(),
            proven_runs: 0,
            total_runs: 0,
            target_time: Duration::ZERO,
            set_end_runs: 0,
            latest_run: None,
        }
    }
}

#[derive(Default)]
struct TargetAcc<'a> {
    proven: usize,
    total: usize,
    time: Duration,
    obs: Vec<Obs<'a>>,
}

/// Every proven unnecessary recipe rerun cause in `runs` (one entry per project and recipe),
/// sorted by critical-path wall time descending.
pub fn causes(runs: &[&Command]) -> Vec<UnopenedCause> {
    let mut out = Vec::new();
    for (project, proj_runs) in crate::summary::groups(runs, |run| run.project.clone()) {
        for (recipe, acc) in collect(&proj_runs) {
            if acc.proven_runs > 0 {
                out.push(to_cause(&project, recipe, &acc, &proj_runs));
            }
        }
    }
    out.sort_by(|a, b| {
        Reverse(a.wall_ms)
            .cmp(&Reverse(b.wall_ms))
            .then_with(|| a.project.cmp(&b.project))
            .then_with(|| a.recipe.cmp(&b.recipe))
    });
    out
}

/// Findings for `fastgate analyze` and `fastgate improve`: one per recipe cause in `runs`
/// (which all belong to one project).
pub(super) fn found<'a>(runs: &[&'a Command], improve: bool) -> Vec<Found<'a>> {
    let Some(project) = runs.first().map(|run| run.project.as_str()) else {
        return Vec::new();
    };
    collect(runs)
        .into_iter()
        .filter(|(_, acc)| acc.proven_runs >= if improve { 2 } else { 1 })
        .map(|(recipe, acc)| finding::build(project, recipe, acc, runs, improve))
        .collect()
}

fn collect<'a>(runs: &[&'a Command]) -> BTreeMap<&'a str, Acc<'a>> {
    let mut by_recipe: BTreeMap<&'a str, Acc<'a>> = BTreeMap::new();
    for &run in runs {
        let mut in_run: BTreeMap<&'a str, Vec<(&'a TargetCost, &'a RecipeCause)>> = BTreeMap::new();
        for target in &run.targets {
            let Some(cause) = &target.rerun_cause else {
                continue;
            };
            for rc in &cause.recipes {
                in_run
                    .entry(rc.recipe.as_str())
                    .or_default()
                    .push((target, rc));
            }
        }
        for (recipe, entries) in in_run {
            record_run(by_recipe.entry(recipe).or_default(), run, &entries);
        }
    }
    by_recipe
}

fn record_run<'a>(
    acc: &mut Acc<'a>,
    run: &'a Command,
    entries: &[(&'a TargetCost, &'a RecipeCause)],
) {
    acc.total_runs += 1;
    let mut proven_targets: BTreeSet<&'a str> = BTreeSet::new();
    let mut first_proven: Option<&'a str> = None;
    for &(target, rc) in entries {
        let entry = acc.targets.entry(target.target.as_str()).or_default();
        entry.total += 1;
        entry.obs.push(Obs { run, cause: rc });
        if measured(run, target, rc) {
            entry.proven += 1;
            let own = own_time(target);
            entry.time = entry.time.saturating_add(own);
            acc.target_time = acc.target_time.saturating_add(own);
            proven_targets.insert(target.target.as_str());
            first_proven.get_or_insert(target.target.as_str());
        }
    }
    if proven_targets.is_empty() {
        return;
    }
    acc.proven_runs += 1;
    if let Some(name) = first_proven {
        acc.latest_run = Some((run, name));
    }
    if alone_at_the_end(run).is_some_and(|(last, _)| proven_targets.contains(last.target.as_str()))
    {
        acc.set_end_runs += 1;
    }
    let saved = critical_path_saved(run, &proven_targets);
    if !saved.is_zero() {
        acc.claims.push(Claim {
            run,
            part: Part::PastTheWait,
            time: saved,
        });
    }
}

fn measured(run: &Command, target: &TargetCost, rc: &RecipeCause) -> bool {
    rc.unopened_proven
        && rc.watch_complete
        && rc.only_recipe_changed
        && !rc.service_reads_made
        && !rc.has_reads
        && rc.added_or_removed == 0
        && rc.changed_count > 0
        && target.status == fastgate_analytics::outcome::PASSED
        && !target.wall.is_zero()
        && !run.asked_for_new_runs()
        && run.edited.is_none()
}

/// How much earlier `run` would have ended without the targets in `proven_targets`.
/// Uses target spans when present so parallel groups are never double-counted.
pub(crate) fn critical_path_saved(run: &Command, proven_targets: &BTreeSet<&str>) -> Duration {
    let spanned = run.targets.iter().filter_map(|t| Some((t, t.span?.1)));
    let mut all_end = Duration::ZERO;
    let mut needed_end = Duration::ZERO;
    let mut any_span = false;
    for (target, end) in spanned {
        any_span = true;
        all_end = all_end.max(end);
        if !proven_targets.contains(target.target.as_str()) {
            needed_end = needed_end.max(end);
        }
    }
    if any_span {
        return all_end.saturating_sub(needed_end);
    }
    let proven_max = run
        .targets
        .iter()
        .filter(|t| proven_targets.contains(t.target.as_str()))
        .map(own_time)
        .max()
        .unwrap_or(Duration::ZERO);
    let needed_max = run
        .targets
        .iter()
        .filter(|t| !proven_targets.contains(t.target.as_str()))
        .map(own_time)
        .max()
        .unwrap_or(Duration::ZERO);
    let saved = proven_max.saturating_sub(needed_max);
    past_wait(run).map_or(saved, |past| saved.min(past))
}

fn to_cause(project: &str, recipe: &str, acc: &Acc<'_>, runs: &[&Command]) -> UnopenedCause {
    let proven_names: Vec<&str> = acc
        .targets
        .iter()
        .filter(|(_, t)| t.proven > 0)
        .map(|(name, _)| *name)
        .collect();
    let obs_map: BTreeMap<&str, Vec<Obs<'_>>> = acc
        .targets
        .iter()
        .map(|(&name, t)| {
            (
                name,
                t.obs
                    .iter()
                    .map(|o| Obs {
                        run: o.run,
                        cause: o.cause,
                    })
                    .collect(),
            )
        })
        .collect();
    let mut replay = line::evaluate(recipe, &proven_names, &obs_map, runs);
    let mut targets: Vec<UnopenedTarget> = acc
        .targets
        .iter()
        .filter(|(_, t)| t.proven > 0)
        .map(|(name, t)| UnopenedTarget {
            target: (*name).to_owned(),
            proven_runs: t.proven,
            total_runs: t.total,
            target_ms: millis(t.time),
            advice: replay
                .per_target
                .remove(*name)
                .unwrap_or(TargetAdvice::NoLine {
                    why: "no suggestion available".to_owned(),
                }),
        })
        .collect();
    targets.sort_by(|a, b| {
        Reverse(a.proven_runs)
            .cmp(&Reverse(b.proven_runs))
            .then_with(|| a.target.cmp(&b.target))
    });
    let wall: Duration = acc.claims.iter().map(|c| c.time).sum();
    UnopenedCause {
        project: project.to_owned(),
        recipe: recipe.to_owned(),
        targets,
        proven_runs: acc.proven_runs,
        total_runs: acc.total_runs,
        wall_ms: millis(wall),
        target_ms: millis(acc.target_time),
        set_end_runs: acc.set_end_runs,
        replay_runs: replay.replay_runs,
        replay_kept: replay.replay_kept,
        replay_saved_ms: replay.replay_saved_ms,
        recommendation: replay.recommendation,
    }
}

#[cfg(test)]
mod tests;
