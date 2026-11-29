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
    let Executed {
        inventory,
        mut end,
        tool,
        warnings,
    } = match runner.execute(ctx, filter, &mut sink) {
        Ok(e) => e,
        Err(d) => {
            let verdict = verdict::cut_short(*d, &sink.results, ctx.run.budget, over_full());
            return Driven {
                verdict,
                tool: None,
                filterable: caps.filter,
            };
        }
    };
    end.report = end
        .report
        .map(|cases| cases.into_iter().map(|r| masked(ctx.launcher, r)).collect());
    // Case IDs are masked wherever they appear, so the inventory is masked the same way.
    let inventory_cases: Vec<CaseId> = inventory
        .cases
        .into_iter()
        .map(|c| CaseId(ctx.launcher.redact(&c.0)))
        .collect();
    // A whole-grain runner checked the filter itself, and learns its cases from its report.
    let mut selected = match filter {
        None => inventory_cases,
        Some(_) if caps.grain == Grain::Whole => inventory_cases,
        Some(text) => match narrow(ctx.target, &inventory_cases, text) {
            Ok(ids) => ids,
            Err(d) => return stopped(*d, tool),
        },
    };
    if caps.grain == Grain::Whole {
        extend_from_report(&mut selected, &end);
    }
    let verdict = verdict::judge(&Inputs {
        target: ctx.target,
        selected: &selected,
        streamed: &sink.results,
        end: &end,
        wants_report: true,
        budget: ctx.run.budget,
        over_full: over_full(),
    });
    let mut verdict = verdict;
    verdict.diagnostics.extend(warnings);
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

/// The cases `filter` takes, or an error that names the closest ones: by name for a text filter,
/// by whole ID for one case.
fn narrow(target: &str, cases: &[CaseId], filter: &Filter) -> fast_gate_diag::Result<Vec<CaseId>> {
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
        d = d.note(format!("closest: {c}"));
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
        assert_eq!(narrow("t", &cases, &holds("lease")).expect("two").len(), 2);
        let exact = Filter::Case(CaseId("b lease_renews".into()));
        assert_eq!(
            narrow("t", &cases, &exact).expect("one"),
            [CaseId("b lease_renews".into())]
        );
        let d = narrow("t", &cases, &holds("lease_expire_x")).expect_err("none");
        assert_eq!(d.code.id, "FG6030");
        assert!(d.notes[0].contains("lease_expires"), "{:?}", d.notes);
    }
}
