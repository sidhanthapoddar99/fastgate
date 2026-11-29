//! One target through the contract: one call that builds, lists and runs with results streaming to
//! the sink, then the name filter applied to the list and the judge. Generic over the runner, so
//! every language takes the same path.

use crate::case::{CaseId, CaseResult};
use crate::contract::{Executed, Filter, Grain, ResultSink, RunCtx, RunEnd, Runner};
use crate::process::Launcher;
use crate::verdict::{self, Inputs, TargetStatus, Verdict};
use fast_gate_diag::{Diagnostic, ExitClass, codes::run as code};

/// Something the run reports as it happens.
pub enum Event<'a> {
    /// A target is about to prepare.
    Start(&'a str),
    /// A case ended.
    Case(&'a str, &'a CaseResult),
}

/// What one target's drive gives.
pub struct Driven {
    pub verdict: Verdict,
    pub tool: Option<String>,
    /// The runner can run a chosen case.
    pub filterable: bool,
}

/// The sink that keeps streamed results and passes each one on as progress.
struct Collect<'p> {
    target: String,
    results: Vec<CaseResult>,
    progress: &'p mut dyn FnMut(Event<'_>),
    launcher: &'p Launcher,
}

/// A result with secrets masked in its output and message, as in the logs, because people without
/// that access read what a run prints and keeps.
fn masked(launcher: &Launcher, mut r: CaseResult) -> CaseResult {
    r.id = CaseId(launcher.redact(&r.id.0));
    r.output = launcher.redact(&r.output);
    r.message = r.message.map(|m| launcher.redact(&m));
    r
}

impl ResultSink for Collect<'_> {
    fn case(&mut self, result: CaseResult) {
        let result = masked(self.launcher, result);
        (self.progress)(Event::Case(&self.target, &result));
        self.results.push(result);
    }
}

/// Drives one target. `over_full` is asked after the run, for the judge.
pub fn drive<R: Runner>(
    runner: &R,
    ctx: &RunCtx<'_>,
    filter: Option<&Filter>,
    over_full: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Event<'_>),
) -> Driven {
    let caps = runner.capabilities();
    let mut sink = Collect {
        target: ctx.target.to_owned(),
        results: Vec::new(),
        progress,
        launcher: ctx.launcher,
    };
    let (verdict, tool) = match runner.execute(ctx, filter, &mut sink) {
        Ok(executed) => judge(
            ctx,
            caps.grain,
            filter,
            executed,
            &sink.results,
            over_full(),
        ),
        Err(d) => (
            verdict::cut_short(*d, &sink.results, ctx.run.budget, over_full()),
            None,
        ),
    };
    Driven {
        verdict,
        tool,
        filterable: caps.filter,
    }
}

/// A runner that lists only the whole command learns its cases from its report, so every case in
/// the report is selected and judged, apart from skipped ones, which prove nothing.
fn extend_from_report(selected: &mut Vec<CaseId>, end: &RunEnd) {
    for r in end.report.iter().flatten() {
        if r.reported != crate::case::Reported::Skipped && !selected.contains(&r.id) {
            selected.push(r.id.clone());
        }
    }
}

/// The verdict on what the runner reported, with the tool it named.
fn judge(
    ctx: &RunCtx<'_>,
    grain: Grain,
    filter: Option<&Filter>,
    executed: Executed,
    streamed: &[CaseResult],
    over_full: bool,
) -> (Verdict, Option<String>) {
    let Executed {
        inventory,
        mut end,
        tool,
        warnings,
    } = executed;
    end.report = end
        .report
        .map(|cases| cases.into_iter().map(|r| masked(ctx.launcher, r)).collect());
    let selected = match selected(ctx, grain, filter, inventory.cases, &end) {
        Ok(ids) => ids,
        Err(d) => return (missed(ctx.target, *d, &end, streamed), tool),
    };
    let mut verdict = verdict::judge(&Inputs {
        target: ctx.target,
        selected: &selected,
        streamed,
        end: &end,
        wants_report: true,
        budget: ctx.run.budget,
        over_full,
    });
    verdict.diagnostics.extend(warnings);
    (verdict, tool)
}

/// The cases the target is judged on: the inventory, masked the way case IDs are masked wherever
/// they appear, narrowed by the filter. A whole-grain runner checked the filter itself, and learns
/// its cases from its report.
fn selected(
    ctx: &RunCtx<'_>,
    grain: Grain,
    filter: Option<&Filter>,
    inventory: Vec<CaseId>,
    end: &RunEnd,
) -> fast_gate_diag::Result<Vec<CaseId>> {
    // The filter is matched on the IDs as the runner gave them, the IDs the runner itself was
    // filtered on, because a mask can hide the very text the filter names.
    let mask = |id: &str| ctx.launcher.redact(id);
    let raw = match filter {
        Some(f) if grain != Grain::Whole => narrow(ctx.target, &inventory, f, &mask)?,
        _ => inventory,
    };
    let mut ids: Vec<CaseId> = raw.iter().map(|c| CaseId(mask(&c.0))).collect();
    if grain == Grain::Whole {
        extend_from_report(&mut ids, end);
    }
    Ok(ids)
}

/// The cases `filter` takes, or an error that names the closest ones: by name for a text filter,
/// by whole ID for one case.
/// The verdict of a target whose filter matched no listed case. A runner that was killed, or that
/// reported cases all the same, contradicts the miss, so the target is not run, exit 3, never a
/// plain miss another target's match could excuse.
fn missed(target: &str, miss: Diagnostic, end: &RunEnd, streamed: &[CaseResult]) -> Verdict {
    let mut v = stopped(miss, None).verdict;
    let reported = !streamed.is_empty() || end.report.as_ref().is_some_and(|r| !r.is_empty());
    if end.killed {
        v.diagnostics.push(Diagnostic::error(
            &code::INTERRUPTED,
            format!("target `{target}`: its process tree was killed at its time cap"),
        ));
    }
    if reported {
        v.diagnostics.push(Diagnostic::error(
            &code::REPORT_DISAGREES,
            format!("target `{target}`: the filter matched none of its listed cases, but the runner reported cases"),
        ));
    }
    if end.killed || reported {
        v.status = TargetStatus::NotRun;
    }
    v
}

fn narrow(
    target: &str,
    cases: &[CaseId],
    filter: &Filter,
    mask: &dyn Fn(&str) -> String,
) -> fast_gate_diag::Result<Vec<CaseId>> {
    let hits: Vec<CaseId> = cases
        .iter()
        .filter(|c| filter.matches(c))
        .cloned()
        .collect();
    if !hits.is_empty() {
        return Ok(hits);
    }
    let text = filter.text();
    let mut scored: Vec<(f64, &CaseId)> = cases
        .iter()
        .map(|c| {
            let against = match filter {
                Filter::Holds(_) => c.name(),
                Filter::Case(_) => c.0.as_str(),
            };
            (strsim::jaro_winkler(text, against), c)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut d = Diagnostic::error(
        &code::FILTER_MATCHES_NOTHING,
        format!(
            "target `{target}`: {} `{text}` matches none of its {} case(s)",
            filter.flag(),
            cases.len()
        ),
    );
    for (_, c) in scored.iter().take(5) {
        d = d.note(format!("closest: {}", mask(&c.0)));
    }
    Err(Box::new(d))
}

/// The verdict of a target that stopped before its cases were judged: failed when its build
/// failed, else not run.
pub(crate) fn stopped(d: Diagnostic, tool: Option<String>) -> Driven {
    let status = match d.code.exit {
        ExitClass::Failed => TargetStatus::Failed,
        _ => TargetStatus::NotRun,
    };
    Driven {
        verdict: Verdict {
            cases: Vec::new(),
            skipped: 0,
            status,
            diagnostics: vec![d],
        },
        tool,
        filterable: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filter_keeps_matching_cases_or_names_the_closest() {
        let cases: Vec<CaseId> = ["b lease_expires", "b lease_renews", "b other"]
            .map(|s| CaseId(s.into()))
            .to_vec();
        let holds = |t: &str| Filter::Holds(t.into());
        let plain = |s: &str| s.to_owned();
        assert_eq!(
            narrow("t", &cases, &holds("lease"), &plain)
                .expect("two")
                .len(),
            2
        );
        let exact = Filter::Case(CaseId("b lease_renews".into()));
        assert_eq!(
            narrow("t", &cases, &exact, &plain).expect("one"),
            [CaseId("b lease_renews".into())]
        );
        let d = narrow("t", &cases, &holds("lease_expire_x"), &plain).expect_err("none");
        assert_eq!(d.code.id, "FG6030");
        assert!(d.notes[0].contains("lease_expires"), "{:?}", d.notes);
    }
}
