//! One target through the contract: one call that builds, lists and runs with results streaming to
//! the sink, then the name filter applied to the list. What it gathers is [`Evidence`], judged by
//! [`crate::verdict::decide`] once the target's tree has retired, so every fault met up to then
//! counts. Generic over the runner, so every language takes the same path.

use crate::case::{CaseId, CaseResult};
use crate::contract::{
    CaseSubset, Executed, Filter, Grain, Listing, ResultSink, RunCtx, RunEnd, Runner,
};
use crate::judge::evidence::{Evidence, Pressure};
use crate::process::Launcher;
use fastgate_diag::{Diagnostic, codes::run as code};

/// Something the run reports as it happens.
pub enum Event<'a> {
    /// A target is about to prepare. A part of a target names its parent target and itself, as
    /// its cases do.
    Start {
        target: &'a str,
        part: Option<&'a str>,
    },
    /// The first failure's neighbourhood is about to run, in a target or one of its parts.
    Around {
        target: &'a str,
        part: Option<&'a str>,
    },
    /// A selected target ended, with the status its judged report gives. It is an observation
    /// for progress views; the run's report stays the record that is judged.
    End(&'a str, crate::TargetStatus),
    /// A case ended, as shown: with secrets masked.
    Case(CaseEvent<'a>),
}

/// A runner's observation before the complete target is judged.
pub struct CaseEvent<'a> {
    pub target: &'a str,
    pub part: Option<&'a str>,
    pub result: &'a CaseResult,
    pub filterable: bool,
    pub log: &'a std::path::Path,
}

/// What one target's drive gives.
pub struct Driven {
    pub evidence: Evidence,
    pub tool: Option<String>,
    /// Which internal selection actually ran, if the runner accepted it.
    pub applied_subset: Option<CaseSubset>,
    pub rust_producer: Option<crate::folder::RustProducerLease>,
    /// The runner can run a chosen case.
    pub filterable: bool,
}

/// The sink that keeps streamed results as the runner gave them, for the judge, and passes each
/// one on masked, as progress.
struct Collect<'p> {
    target: String,
    results: Vec<CaseResult>,
    applied_subset: Option<CaseSubset>,
    rust_producer: Option<crate::folder::RustProducerLease>,
    progress: &'p mut dyn FnMut(Event<'_>),
    launcher: &'p Launcher,
    filterable: bool,
}

/// A result with secrets masked in its ID, output and message, as in the logs, because people
/// without that access read what a run prints and keeps.
fn masked(launcher: &Launcher, r: &CaseResult) -> CaseResult {
    let mut r = r.clone();
    r.id = CaseId(launcher.redact(&r.id.0));
    r.output = launcher.redact(&r.output);
    r.message = r.message.map(|m| launcher.redact(&m));
    r
}

impl ResultSink for Collect<'_> {
    fn case(&mut self, result: CaseResult) {
        (self.progress)(Event::Case(CaseEvent {
            target: &self.target,
            part: None,
            result: &masked(self.launcher, &result),
            filterable: self.filterable,
            log: self.launcher.log_path(),
        }));
        self.results.push(result);
    }

    fn applied_subset(&mut self, subset: &CaseSubset) {
        self.applied_subset = Some(subset.clone());
    }

    fn rust_producer(&mut self, lease: crate::folder::RustProducerLease) {
        self.rust_producer = Some(lease);
    }
}

/// Drives one target and gathers its evidence.
pub fn drive<R: Runner>(
    runner: &R,
    ctx: &RunCtx<'_>,
    filter: Option<&Filter>,
    phase: &mut crate::session::Phase,
    progress: &mut dyn FnMut(Event<'_>),
) -> Driven {
    let caps = runner.capabilities();
    let mut sink = Collect {
        target: ctx.target.to_owned(),
        results: Vec::new(),
        applied_subset: None,
        rust_producer: None,
        progress,
        launcher: ctx.launcher,
        filterable: caps.filter,
    };
    let mut executed = runner.execute(ctx, filter, phase, &mut sink);
    let applied_subset = checked_subset(ctx, filter, &mut executed, sink.applied_subset);
    let selection = selected(
        ctx.target,
        caps.grain,
        filter,
        executed.inventory,
        executed.end.as_ref(),
    );
    let tool = executed.tool.shown();
    Driven {
        evidence: Evidence {
            target: ctx.target.to_owned(),
            selection,
            end: executed.end,
            tool: executed.tool,
            tool_required: caps.grain == Grain::Case,
            prior_attempts: executed.prior_attempts,
            rust_cases: executed.rust_cases,
            streamed: sink.results,
            faults: executed.faults,
            warnings: executed.warnings,
            budget: ctx.run.budget,
            pressure: Pressure::NotApplicable,
        },
        tool,
        applied_subset,
        rust_producer: sink.rust_producer,
        filterable: caps.filter,
    }
}

fn checked_subset(
    ctx: &RunCtx<'_>,
    filter: Option<&Filter>,
    executed: &mut Executed,
    subset: Option<CaseSubset>,
) -> Option<CaseSubset> {
    let subset = subset?;
    let expected = filter.is_none() && ctx.subset.is_some_and(|plan| plan.permits(&subset));
    let complete = !executed.end.as_ref().is_some_and(|end| end.exit == Some(0))
        || matches!(&executed.inventory, Listing::Cases(cases) if subset.exactly_runs(cases));
    if !expected || !complete {
        executed.faults.push(Diagnostic::error(
            &code::REPORT_DISAGREES,
            format!(
                "target `{}`: the runner's inventory disagrees with its internal case selection",
                ctx.target
            ),
        ));
    }
    expected.then_some(subset)
}

/// A runner that lists only the whole command learns its cases from its report, so every case in
/// the report is selected and judged, apart from skipped ones, which prove nothing.
fn extend_from_report(selected: &mut Vec<CaseId>, end: Option<&RunEnd>) {
    let Some(crate::contract::Report::Read(rows)) = end.map(|end| &end.report) else {
        return;
    };
    for r in rows {
        if r.reported != crate::case::Reported::Skipped && !selected.contains(&r.id) {
            selected.push(r.id.clone());
        }
    }
}

/// The cases the target is judged on, by the IDs the runner gave, narrowed by the filter. The
/// filter is matched on those IDs, the IDs the runner itself was filtered on. A whole-grain runner
/// checked the filter itself, and learns its cases from its report.
fn selected(
    target: &str,
    grain: Grain,
    filter: Option<&Filter>,
    inventory: Listing,
    end: Option<&RunEnd>,
) -> Listing {
    let Listing::Cases(mut cases) = inventory else {
        return inventory;
    };
    if grain == Grain::Whole {
        extend_from_report(&mut cases, end);
        return Listing::Cases(cases);
    }
    match filter {
        Some(f) => match narrow(target, &cases, f, grain) {
            Ok(hits) => Listing::Cases(hits),
            Err(miss) => Listing::Missed(*miss),
        },
        None => Listing::Cases(cases),
    }
}

/// The cases `filter` takes, or an error that names the closest ones: by name for a text filter,
/// by whole ID for one case. The error holds the IDs as given; it is masked with the verdict.
pub(crate) fn narrow(
    target: &str,
    cases: &[CaseId],
    filter: &Filter,
    grain: Grain,
) -> fastgate_diag::Result<Vec<CaseId>> {
    let by_id = grain == Grain::File || matches!(filter, Filter::Case(_));
    let hits: Vec<CaseId> = cases
        .iter()
        .filter(|id| match filter {
            Filter::Holds(text) => filter_name(id, by_id).contains(text),
            Filter::Case(c) => c == *id,
        })
        .cloned()
        .collect();
    if !hits.is_empty() {
        return Ok(hits);
    }
    let text = filter.text();
    let mut scored: Vec<(f64, &CaseId)> = cases
        .iter()
        .map(|c| (strsim::jaro_winkler(text, filter_name(c, by_id)), c))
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
        d = d.note(format!("closest: {}", c.0));
    }
    Err(Box::new(d))
}

fn filter_name(id: &CaseId, by_id: bool) -> &str {
    if by_id { &id.0 } else { id.name() }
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
        assert_eq!(
            narrow("t", &cases, &holds("lease"), Grain::Case)
                .expect("two")
                .len(),
            2
        );
        let exact = Filter::Case(CaseId("b lease_renews".into()));
        assert_eq!(
            narrow("t", &cases, &exact, Grain::Case).expect("one"),
            [CaseId("b lease_renews".into())]
        );
        let d = narrow("t", &cases, &holds("lease_expire_x"), Grain::Case).expect_err("none");
        assert_eq!(d.code.id, "FG6030");
        assert!(d.notes[0].contains("lease_expires"), "{:?}", d.notes);
    }
}
