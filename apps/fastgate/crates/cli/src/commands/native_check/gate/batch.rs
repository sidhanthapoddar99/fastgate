//! Credit both native rungs at the same validation cut.

use super::super::{outcome, pick::Pick, tree::lookup::Plan, worker::hit_report};
use crate::frame::spec::Outcome;
use fastgate_config::{Loaded, global::CacheTree};
use fastgate_home::{Home, ProjectId};
use fastgate_lint::{Control, Ctx, Mode};
use fastgate_reuse::BatchTiming;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::time::Duration;

pub(in crate::commands) struct Credit {
    pub outcomes: [Outcome; 2],
    pub timing: BatchTiming,
    pub coverage: Duration,
    pub speculative_origins: Vec<String>,
    pub recipes: BTreeMap<String, crate::commands::worktree_cache::Recipe>,
    pub shared_clippy: BTreeMap<String, String>,
    pub cross_checkout_credits: usize,
}

pub(in crate::commands) fn credited_batch(
    reference: &str,
    loaded: &Loaded,
    picks: [&Pick; 2],
    home: &Home,
    project: &ProjectId,
    (ambient, threads): (&BTreeMap<OsString, OsString>, usize),
) -> Option<Credit> {
    let no_work = picks.map(|pick| pick.no_work(loaded));
    if loaded.cache_tree() != CacheTree::On && no_work.contains(&false) {
        return None;
    }
    let jobs = std::array::from_fn::<_, 2, _>(|i| {
        if no_work[i] {
            Vec::new()
        } else {
            picks[i].jobs(loaded)
        }
    });
    let groups = std::array::from_fn::<_, 2, _>(|i| {
        let pick = picks[i];
        (
            pick,
            jobs[i].as_slice(),
            context(loaded, pick, project, threads),
        )
    });
    let mut plan = Plan::for_groups(loaded, &groups, (home, project), ambient);
    if !plan.ready() {
        return None;
    }
    let speculative_origins = plan.speculative_origins().map(str::to_owned).collect();
    let recipes = plan.recipes();
    let shared_clippy = super::clippy::aliases(loaded, picks[0], picks[1])
        .into_iter()
        .filter(|(alias, source)| plan.same_coverage(alias, source))
        .map(|(alias, source)| (alias.to_owned(), source.to_owned()))
        .collect();
    let cross_checkout_credits = plan.cross_checkout_credits();
    let outcomes = std::array::from_fn(|i| {
        if no_work[i] {
            outcome(false, reference, loaded, picks[i], &[], &[], &[])
        } else {
            hit_report(false, reference, loaded, picks[i], &jobs[i], &mut plan)
        }
    });
    outcomes
        .iter()
        .all(|report| report.exit_code(true) == 0)
        .then_some(Credit {
            outcomes,
            timing: plan.timing,
            coverage: plan.coverage_time,
            speculative_origins,
            recipes,
            shared_clippy,
            cross_checkout_credits,
        })
}

fn context<'a>(
    loaded: &'a Loaded,
    pick: &'a Pick,
    project: &'a ProjectId,
    threads: usize,
) -> Ctx<'a> {
    Ctx {
        root: &loaded.root,
        project_files: &pick.files,
        tracked_files: &pick.tracked,
        mode: Mode::Check,
        threads,
        limit: fastgate_config::DEFAULT_TIMEOUT,
        control: Control {
            project: Some(project),
            ..Control::default()
        },
    }
}
