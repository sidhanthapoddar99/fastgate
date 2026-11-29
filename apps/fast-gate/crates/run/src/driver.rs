//! One target through the contract: prepare, list, narrow by the name filter, run with results
//! streaming to the sink, then judge. Generic over the runner, so every language takes the same
//! path.

use crate::case::{CaseId, CaseResult};
use crate::contract::{CaseSelection, Grain, ResultSink, RunCtx, RunEnd, Runner};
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
}

/// The sink that keeps streamed results and passes each one on as progress.
struct Collect<'p> {
    target: String,
    results: Vec<CaseResult>,
    progress: &'p mut dyn FnMut(Event<'_>),
}

impl ResultSink for Collect<'_> {
    fn case(&mut self, result: CaseResult) {
        (self.progress)(Event::Case(&self.target, &result));
        self.results.push(result);
    }
}

/// Drives one target. `over_full` is asked after the run, for the judge.
pub fn drive<R: Runner>(
    runner: &R,
    ctx: &RunCtx<'_>,
    filter: Option<&str>,
    over_full: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Event<'_>),
) -> Driven {
    let caps = runner.capabilities();
    let (prepared, tool) = match runner.prepare(ctx) {
        Ok(p) => p,
        Err(d) => return stopped(*d, None),
    };
    let inventory = match runner.list(ctx, &prepared) {
        Ok(i) => i,
        Err(d) => return stopped(*d, tool),
    };
    let selection = match filter {
        None => CaseSelection::All,
        // A runner that cannot pick cases runs all of them or none: a filter that matches one of
        // its listed names, the whole command's included, runs the whole command.
        Some(text) if !caps.filter => {
            if inventory.cases.iter().any(|c| c.0.contains(text)) {
                CaseSelection::All
            } else {
                let d = Diagnostic::error(
                    &code::FILTER_MATCHES_NOTHING,
                    format!(
                        "target `{}`: its runner runs the whole command, named `{}`, and --filter `{text}` does not match it",
                        ctx.target, ctx.target
                    ),
                );
                return stopped(d, tool);
            }
        }
        Some(text) => match narrow(ctx.target, &inventory.cases, text) {
            Ok(ids) => CaseSelection::Only(ids),
            Err(d) => return stopped(*d, tool),
        },
    };
    let mut sink = Collect {
        target: ctx.target.to_owned(),
        results: Vec::new(),
        progress,
    };
    let end = match runner.run(ctx, &prepared, &selection, &mut sink) {
        Ok(end) => end,
        Err(d) => return stopped(*d, tool),
    };
    let mut selected: Vec<CaseId> = selection.of(&inventory).into_iter().cloned().collect();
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
    Driven { verdict, tool }
}

/// A runner that lists only the whole command learns its cases from its report, so every case in
/// the report is selected and judged.
fn extend_from_report(selected: &mut Vec<CaseId>, end: &RunEnd) {
    for r in end.report.iter().flatten() {
        if !selected.contains(&r.id) {
            selected.push(r.id.clone());
        }
    }
}

/// The cases whose ID holds `text`, or an error that names the closest ones.
fn narrow(target: &str, cases: &[CaseId], text: &str) -> fast_gate_diag::Result<Vec<CaseId>> {
    let hits: Vec<CaseId> = cases
        .iter()
        .filter(|c| c.0.contains(text))
        .cloned()
        .collect();
    if !hits.is_empty() {
        return Ok(hits);
    }
    let mut scored: Vec<(f64, &CaseId)> = cases
        .iter()
        .map(|c| {
            let name = c.0.rsplit(' ').next().unwrap_or(&c.0);
            (strsim::jaro_winkler(text, name), c)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut d = Diagnostic::error(
        &code::FILTER_MATCHES_NOTHING,
        format!(
            "target `{target}`: --filter `{text}` matches none of its {} case(s)",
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
fn stopped(d: Diagnostic, tool: Option<String>) -> Driven {
    let status = match d.code.exit {
        ExitClass::Failed => TargetStatus::Failed,
        _ => TargetStatus::NotRun,
    };
    Driven {
        verdict: Verdict {
            cases: Vec::new(),
            status,
            diagnostics: vec![d],
        },
        tool,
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
        assert_eq!(narrow("t", &cases, "lease").expect("two").len(), 2);
        let d = narrow("t", &cases, "lease_expire_x").expect_err("none");
        assert_eq!(d.code.id, "FG6030");
        assert!(d.notes[0].contains("lease_expires"), "{:?}", d.notes);
    }
}
