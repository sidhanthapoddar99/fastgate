//! One finding per recipe that makes groups run again when none of the changed files was opened.
//!
//! Aggregates across all affected groups of a project by cause (recipe name), never once per
//! group. Measures critical-path wall time per run so parallel groups are never double-counted.

use super::{Claim, Found, Next, Part, Rule, Sure, count, id, said};
use crate::numbers::{millis, own_time, past_wait};
use crate::story::alone_at_the_end;
use fastgate_analytics::commands::{Command, TargetCost};
use fastgate_base::rerun_cause::RecipeCause;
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
}

/// One group affected by an [`UnopenedCause`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnopenedTarget {
    pub target: String,
    pub proven_runs: usize,
    pub total_runs: usize,
    pub target_ms: u64,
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

impl<'a> Default for Acc<'a> {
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
    _marker: std::marker::PhantomData<&'a ()>,
}

/// Every proven unnecessary recipe rerun cause in `runs` (one entry per project and recipe),
/// sorted by critical-path wall time descending.
pub fn causes(runs: &[&Command]) -> Vec<UnopenedCause> {
    let mut out = Vec::new();
    for (project, proj_runs) in crate::summary::groups(runs, |run| run.project.clone()) {
        for (recipe, acc) in collect(&proj_runs) {
            if acc.proven_runs > 0 {
                out.push(to_cause(&project, recipe, &acc));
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
pub(super) fn found<'a>(runs: &[&'a Command]) -> Vec<Found<'a>> {
    let Some(project) = runs.first().map(|run| run.project.as_str()) else {
        return Vec::new();
    };
    collect(runs)
        .into_iter()
        .filter(|(_, acc)| acc.proven_runs > 0)
        .map(|(recipe, acc)| build_finding(project, recipe, acc))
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
                in_run.entry(rc.recipe.as_str()).or_default().push((target, rc));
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
        if rc.unopened_proven {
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
    if alone_at_the_end(run).is_some_and(|(last, _)| proven_targets.contains(last.target.as_str())) {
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

fn to_cause(project: &str, recipe: &str, acc: &Acc<'_>) -> UnopenedCause {
    let mut targets: Vec<UnopenedTarget> = acc
        .targets
        .iter()
        .filter(|(_, t)| t.proven > 0)
        .map(|(name, t)| UnopenedTarget {
            target: (*name).to_owned(),
            proven_runs: t.proven,
            total_runs: t.total,
            target_ms: millis(t.time),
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
    }
}

fn build_finding<'a>(project: &str, recipe: &'a str, acc: Acc<'a>) -> Found<'a> {
    let summary = to_cause(project, recipe, &acc);
    let group_names = format_groups(&summary.targets);
    let groups_label = count(summary.targets.len(), "group");
    let title = format!("recipe {recipe}: {groups_label} ({group_names}) ran again on unopened files");
    let recipe_owned = recipe.to_owned();
    let proven = summary.proven_runs;
    let total = summary.total_runs;
    let names_for_msg = group_names.clone();
    let message = Box::new(move |time: &str| {
        format!(
            "recipe `{recipe_owned}` made {names_for_msg} run again for {time}; in {proven} of {} none of the changed files was one that they opened",
            count(total, "run")
        )
    });
    let evidence = format_evidence(&summary);
    let next = match acc.latest_run {
        Some((run, target)) => Next::Why {
            target: target.to_owned(),
            run: id(run),
        },
        None => Next::Target {
            project: project.to_owned(),
            target: summary
                .targets
                .first()
                .map_or_else(String::new, |t| t.target.clone()),
        },
    };
    Found {
        rule: Rule::UnopenedRecipe,
        about: None,
        claims: acc.claims,
        title,
        message,
        evidence,
        sure: Sure::AtMost,
        why: format!(
            "so much earlier the runs had ended if {group_names} had reused their passes when recipe `{recipe}` changed unopened files"
        ),
        next,
    }
}

fn format_groups(targets: &[UnopenedTarget]) -> String {
    let shown: Vec<&str> = targets.iter().take(4).map(|t| t.target.as_str()).collect();
    if targets.len() > 4 {
        format!("{}, +{} more", shown.join(", "), targets.len() - 4)
    } else {
        shown.join(", ")
    }
}

fn format_evidence(summary: &UnopenedCause) -> String {
    let mut parts = Vec::new();
    let per_target: Vec<String> = summary
        .targets
        .iter()
        .map(|t| format!("{} ({}/{})", t.target, t.proven_runs, t.total_runs))
        .collect();
    parts.push(format!("proven unopened: {}", per_target.join(", ")));
    if summary.target_ms > summary.wall_ms {
        parts.push(format!(
            "combined group time: {}",
            said(Duration::from_millis(summary.target_ms))
        ));
    }
    if summary.set_end_runs > 0 {
        parts.push(format!(
            "set the end of {} of {} proven runs",
            summary.set_end_runs, summary.proven_runs
        ));
    }
    parts.join(". ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::findings::findings;
    use fastgate_analytics::commands::{Busy, Cases, Held, Parts, Phases, Waits};
    use fastgate_analytics::local_time::Day;
    use fastgate_analytics::outcome;
    use fastgate_base::rerun_cause::{RecipeCause, RerunCause};
    use fastgate_base::starter::Starter;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn test_cmd(id: &str, started_ms: i64, whole: Duration) -> Command {
        Command {
            id: id.into(),
            short_id: Some(format!("s-{id}")),
            project: "proj-1".into(),
            started_ms,
            saved_ms: None,
            uncommitted: None,
            command: "run".into(),
            args: Some(vec!["--all".into()]),
            started_by: Starter::Unknown,
            worktree: "/w".into(),
            commit: None,
            filter: None,
            fastgate: "0.9.2".into(),
            report: None,
            exit: 0,
            whole,
            parts: Ok(Parts {
                waited: Duration::ZERO,
                ready: Duration::ZERO,
                built: Duration::ZERO,
                tested: whole,
                finished: Duration::ZERO,
            }),
            wait_reason: None,
            wait_kind: None,
            edited: None,
            grant_bytes: None,
            grant_threads: Some(4),
            widths: None,
            targets: Vec::new(),
            reused: Vec::new(),
            units: Vec::new(),
            failures: Vec::new(),
            graph: None,
        }
    }

    fn test_target(name: &str, start: u64, end: u64) -> TargetCost {
        let wall = secs(end - start);
        TargetCost {
            kind: "test".into(),
            target: name.into(),
            status: outcome::PASSED.into(),
            span: Some((secs(start), secs(end))),
            wall,
            cases: Some(Cases::default()),
            writes: Err("not measured".into()),
            cpu: Ok(Busy {
                cpu: wall,
                waiting: None,
            }),
            phases: Ok(Phases::default()),
            waits: Waits {
                others: Some(Duration::ZERO),
            },
            held: Held::default(),
            why_ran: None,
            rerun_cause: None,
            placement: None,
            peak_bytes: None,
            average_bytes: None,
            log: None,
        }
    }

    fn with_cause(mut t: TargetCost, recipe: &str, proven: bool) -> TargetCost {
        t.rerun_cause = Some(RerunCause {
            recipes: vec![RecipeCause {
                recipe: recipe.into(),
                changed: vec!["copy/other.txt".into()],
                changed_count: 1,
                opened_dirs: vec!["copy/used".into()],
                unopened_proven: proven,
                build_known: true,
                only_recipe_changed: true,
                watch_complete: true,
                ..Default::default()
            }],
        });
        t
    }

    #[test]
    fn groups_two_targets_into_one_finding_per_recipe_with_critical_path_cost() {
        let mut r1 = test_cmd("r1", 1_000, secs(20));
        r1.targets = vec![
            with_cause(test_target("app.a", 0, 20), "stage", true),
            with_cause(test_target("app.b", 0, 15), "stage", true),
            test_target("app.needed", 0, 5),
        ];
        let mut r2 = test_cmd("r2", 2_000, secs(20));
        r2.targets = vec![
            with_cause(test_target("app.a", 0, 20), "stage", true),
            with_cause(test_target("app.b", 0, 15), "stage", true),
            test_target("app.needed", 0, 5),
        ];
        let runs = [&r1, &r2];
        let list = causes(&runs);
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].recipe, "stage");
        assert_eq!(list[0].targets.len(), 2);
        // Critical path saved per run is 20s - 5s = 15s (not 20s + 15s = 35s).
        assert_eq!(list[0].wall_ms, 30_000);
        assert_eq!(list[0].target_ms, 70_000);
        assert_eq!(list[0].set_end_runs, 2);

        let days: [Day; 0] = [];
        let found = findings(&runs, &days, 10);
        let recipe_findings: Vec<_> = found
            .first
            .iter()
            .filter(|f| f.rule == Rule::UnopenedRecipe)
            .collect();
        assert_eq!(recipe_findings.len(), 1);
        assert_eq!(recipe_findings[0].time_ms, 30_000);
        assert!(recipe_findings[0].message.contains("recipe `stage`"));
        assert!(recipe_findings[0].message.contains("app.a, app.b"));

        let sets_end = found
            .first
            .iter()
            .find(|f| f.rule == Rule::SetsTheEnd)
            .expect("app.a sets the end");
        assert!(
            sets_end.evidence.contains("repeated on unopened recipe files"),
            "{}",
            sets_end.evidence
        );
    }

    #[test]
    fn unproven_recipe_change_produces_no_finding() {
        let mut r1 = test_cmd("r1", 1_000, secs(20));
        r1.targets = vec![with_cause(test_target("app.a", 0, 20), "stage", false)];
        let runs = [&r1];
        assert!(causes(&runs).is_empty());
        let days: [Day; 0] = [];
        let found = findings(&runs, &days, 10);
        assert!(found.first.iter().all(|f| f.rule != Rule::UnopenedRecipe));
    }
}
