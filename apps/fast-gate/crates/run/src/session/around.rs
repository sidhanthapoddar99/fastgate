//! Retain the primary verdict and run only the first failure's unrun neighbours.

use super::target::{Pass, judged};
use crate::contract::{Filter, Listing, RunCtx};
use crate::driver::Event;
use crate::judge::evidence::Evidence;
use crate::machine::LoadWatch;
use crate::nextest::{NextestRunner, Schedule};
use crate::session::fail_fast::{CaseOutcome, Move, Phase, Stopped, neighbours};
use crate::verdict::{CaseStatus, TargetStatus, Verdict};
use crate::{CaseId, Reported};
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn first_failed(evidence: &Evidence, verdict: &Verdict) -> Option<CaseId> {
    let failed: BTreeSet<_> = verdict
        .cases
        .iter()
        .filter(|case| case.status == CaseStatus::Failed)
        .map(|case| &case.result.id)
        .collect();
    if failed.is_empty() {
        return None;
    }
    evidence
        .streamed
        .iter()
        .map(|row| &row.id)
        .find(|id| failed.contains(id))
        .or_else(|| {
            verdict
                .cases
                .iter()
                .find(|c| c.status == CaseStatus::Failed)
                .map(|c| &c.result.id)
        })
        .cloned()
}

pub(super) fn observe_native_failure(phase: &mut Phase, event: &Event<'_>) {
    if let Event::Case(target, case) = event
        && matches!(case.reported, Reported::Failed | Reported::TimedOut)
        && matches!(phase, Phase::Running)
    {
        phase.advance(Move::Failure(Stopped::pending(target)));
    }
}

pub(super) fn after(
    ctx: &RunCtx<'_>,
    watch: &LoadWatch,
    filter: Option<&Filter>,
    primary: &mut Pass,
    phase: &mut Phase,
    progress: &mut dyn FnMut(Event<'_>),
) {
    if primary.paused.is_none() && primary.first_failed.is_none() && matches!(phase, Phase::Running)
    {
        return;
    }
    let first = primary
        .paused
        .as_ref()
        .and_then(|pause| pause.first.clone())
        .or_else(|| primary.first_failed.clone());
    if let Some(i) = primary
        .verdict
        .cases
        .iter()
        .position(|case| Some(&case.result.id) == first.as_ref())
    {
        primary.verdict.cases[..=i].rotate_right(1);
    }
    let stop = stopped(ctx, filter, primary, first.as_ref());
    if let Phase::Stopping(pending) = phase {
        *pending = stop;
    } else {
        phase.advance(Move::Failure(stop));
    }
    let Some(first) = first else {
        return;
    };
    if !can_investigate(primary) || (primary.paused.is_none() && filter.is_none()) {
        return;
    }
    let cases = plan(ctx, primary, &first);
    if cases.is_empty() {
        return;
    }
    phase.advance(Move::Drained);
    progress(Event::Around(ctx.target));
    let around = judged(ctx, watch, None, Schedule::Around(&cases), progress);
    if let Phase::Around(stop) = phase {
        merge(ctx, primary, around, &cases, stop);
    }
}

fn can_investigate(primary: &Pass) -> bool {
    primary.verdict.status == TargetStatus::Failed
        || (primary
            .paused
            .as_ref()
            .is_some_and(|pause| pause.remaining.is_some())
            && primary.verdict.diagnostics.iter().all(|d| {
                d.severity != fast_gate_diag::Severity::Error || d.code.id == code::UNJUDGED.id
            }))
}

fn stopped(
    ctx: &RunCtx<'_>,
    filter: Option<&Filter>,
    primary: &Pass,
    first: Option<&CaseId>,
) -> Stopped {
    let not_run = match &primary.paused {
        Some(pause) => pause.remaining.as_ref().map(|cases| {
            cases
                .iter()
                .filter(|id| filter.is_none_or(|f| f.matches(id)))
                .cloned()
                .collect()
        }),
        None if primary.verdict.status == TargetStatus::Failed => Some(Vec::new()),
        None => None,
    };
    Stopped {
        target: ctx.target.to_owned(),
        first_case: first.cloned(),
        neighbourhood: Vec::new(),
        not_run,
        untouched_targets: Vec::new(),
    }
}

fn plan(ctx: &RunCtx<'_>, primary: &mut Pass, first: &CaseId) -> Vec<CaseId> {
    let Some(nextest) = NextestRunner::of(&ctx.run.kind) else {
        return Vec::new();
    };
    if let Some(pause) = &primary.paused {
        return neighbours(first, pause.remaining.iter().flatten());
    }
    match nextest.inventory(ctx) {
        Listing::Cases(cases) => {
            let ran: BTreeSet<_> = primary.verdict.cases.iter().map(|c| &c.result.id).collect();
            neighbours(first, cases.iter().filter(|id| !ran.contains(id)))
        }
        Listing::Unknown(why) | Listing::Unbuilt(why) | Listing::Missed(why) => {
            could_not_run(primary, ctx, &why.cause);
            Vec::new()
        }
    }
}

fn merge(
    ctx: &RunCtx<'_>,
    primary: &mut Pass,
    around: Pass,
    planned: &[CaseId],
    stop: &mut Stopped,
) {
    primary.peak_bytes = primary.peak_bytes.max(around.peak_bytes);
    let mut around = around.verdict;
    let accounted: BTreeMap<_, _> = around
        .cases
        .iter()
        .map(|c| (&c.result.id, c.status))
        .collect();
    for id in planned {
        let status = accounted.get(id).copied().unwrap_or(CaseStatus::NotRun);
        stop.neighbourhood.push(CaseOutcome {
            case: id.clone(),
            status,
        });
    }
    if let Some(not_run) = &mut stop.not_run {
        not_run.retain(|id| !accounted.contains_key(id));
    }
    if matches!(around.status, TargetStatus::NotRun | TargetStatus::NoTests)
        || stop
            .neighbourhood
            .iter()
            .any(|case| case.status == CaseStatus::NotRun)
    {
        could_not_run(primary, ctx, "one or more cases have no verdict");
    }
    primary.verdict.cases.append(&mut around.cases);
    primary.verdict.diagnostics.append(&mut around.diagnostics);
    primary.verdict.skipped = primary.verdict.skipped.max(around.skipped);
}

pub(super) fn mask(phase: &mut Phase, ctx: &RunCtx<'_>) {
    if let Phase::Stopping(stop) | Phase::Around(stop) = phase {
        for id in stop
            .first_case
            .iter_mut()
            .chain(stop.not_run.iter_mut().flatten())
            .chain(stop.neighbourhood.iter_mut().map(|case| &mut case.case))
        {
            id.0 = ctx.launcher.redact(&id.0);
        }
    }
}

fn could_not_run(primary: &mut Pass, ctx: &RunCtx<'_>, why: &str) {
    primary.verdict.status = TargetStatus::NotRun;
    primary.verdict.diagnostics.push(Diagnostic::error(
        &code::NOT_RUN,
        format!(
            "target `{}`: the failure's neighbourhood could not run: {why}",
            ctx.target
        ),
    ));
}
