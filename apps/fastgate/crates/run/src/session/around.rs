//! Retain the primary verdict and run only the first failure's unrun neighbours.

use super::target::{Pass, judged};
use crate::CaseId;
use crate::contract::{Filter, Listing, RunCtx};
use crate::driver::Event;
use crate::judge::evidence::Evidence;
use crate::machine::LoadWatch;
use crate::nextest::{NextestRunner, Schedule};
use crate::session::fail_fast::{
    CaseOutcome, Move, NativeStop, Phase, Stopped, TargetCompletion, neighbours,
};
use crate::verdict::{CaseStatus, TargetStatus, Verdict};
use fastgate_diag::{Diagnostic, codes::run as code};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn first_failed(evidence: &Evidence, verdict: &Verdict) -> Option<CaseId> {
    // A whole-command row needs the command's verdict before it can close admission.
    let failed: BTreeSet<_> = verdict
        .cases
        .iter()
        .filter(|case| {
            case.status == CaseStatus::Failed
                && (!case.result.whole || verdict.status == TargetStatus::Failed)
        })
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
                .find(|c| failed.contains(&c.result.id))
                .map(|c| &c.result.id)
        })
        .cloned()
}

pub(super) fn after(
    ctx: &RunCtx<'_>,
    watch: &LoadWatch,
    filter: Option<&Filter>,
    primary: &mut Pass,
    phase: &mut Phase,
    progress: &mut dyn FnMut(Event<'_>),
) {
    if matches!(phase, Phase::Running) && primary.first_failed.is_none() {
        return;
    }
    let native = match &*phase {
        Phase::Reconciled(evidence) => Some(evidence),
        _ => None,
    };
    let first = native
        .and_then(|stop| stop.first.clone())
        .or_else(|| primary.first_failed.clone());
    move_first(primary, first.as_ref());
    let stop = stopped(ctx, filter, primary, phase, first.as_ref());
    let cases = match first {
        Some(first)
            if can_investigate(primary, native) && (native.is_some() || filter.is_some()) =>
        {
            plan(ctx, primary, native, &first)
        }
        _ => Vec::new(),
    };
    phase.advance(Move::Investigate(stop));
    if !cases.is_empty() {
        progress(Event::Around {
            target: ctx.target,
            part: None,
        });
        let around = judged(ctx, watch, None, Schedule::Around(&cases), phase, progress);
        let Phase::Around(stop) = phase else {
            unreachable!("the neighbourhood runs without stopping");
        };
        merge(ctx, primary, around, &cases, stop);
    }
}

fn move_first(primary: &mut Pass, first: Option<&CaseId>) {
    if let Some(i) = primary
        .verdict
        .cases
        .iter()
        .position(|case| Some(&case.result.id) == first)
    {
        primary.verdict.cases[..=i].rotate_right(1);
    }
}

fn can_investigate(primary: &Pass, native: Option<&NativeStop>) -> bool {
    primary.verdict.status == TargetStatus::Failed
        || (native.is_some_and(|stop| stop.remaining.is_some())
            && primary.verdict.diagnostics.iter().all(|d| {
                d.severity != fastgate_diag::Severity::Error || d.code.id == code::UNJUDGED.id
            }))
}

fn stopped(
    ctx: &RunCtx<'_>,
    filter: Option<&Filter>,
    primary: &Pass,
    phase: &Phase,
    first: Option<&CaseId>,
) -> Stopped {
    let not_run = match phase {
        Phase::Reconciled(stop) => stop.remaining.as_ref().map(|cases| {
            cases
                .iter()
                .filter(|id| filter.is_none_or(|f| f.matches(id)))
                .cloned()
                .collect()
        }),
        Phase::Running if primary.verdict.status == TargetStatus::Failed => Some(Vec::new()),
        _ => None,
    };
    let target_completion =
        if matches!(phase, Phase::Running) || not_run.as_ref().is_some_and(Vec::is_empty) {
            TargetCompletion::Complete
        } else {
            TargetCompletion::Stopped
        };
    Stopped {
        target: ctx.target.to_owned(),
        target_completion,
        first_case: first.cloned(),
        neighbourhood: Vec::new(),
        not_run,
        untouched_targets: Vec::new(),
        untouched_parts: Vec::new(),
    }
}

fn plan(
    ctx: &RunCtx<'_>,
    primary: &mut Pass,
    native: Option<&NativeStop>,
    first: &CaseId,
) -> Vec<CaseId> {
    if crate::nextest::is_doc(first) {
        return Vec::new();
    }
    let Some(nextest) = NextestRunner::of(&ctx.run.kind) else {
        return Vec::new();
    };
    if let Some(stop) = native {
        return neighbours(first, stop.remaining.iter().flatten());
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
    primary.busy = crate::process::busy::both(primary.busy, around.busy);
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
        not_run.retain(|id| {
            accounted
                .get(id)
                .is_none_or(|status| *status == CaseStatus::NotRun)
        });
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
    if let Phase::Around(stop) = phase {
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
