//! One target through the contract: one call that builds, lists and runs with results streaming to
//! the sink, then the name filter applied to the list. What it gathers is [`Evidence`], judged by
//! [`crate::verdict::decide`] once the target's tree has retired, so every fault met up to then
//! counts. Generic over the runner, so every language takes the same path.

use crate::case::{CaseId, CaseResult};
use crate::contract::{Built, Filter, Grain, Listing, ResultSink, RunCtx, RunEnd, Runner};
use crate::judge::evidence::{Evidence, Pressure};
use crate::judge::said::Folders;
use crate::process::Launcher;
use crate::skips::SkipList;
use fastgate_diag::{Diagnostic, codes::run as code};

/// Something the run reports as it happens.
pub enum Event<'a> {
    /// A target is about to prepare. A part of a target names its parent target and itself, as
    /// its cases do.
    Start {
        target: &'a str,
        part: Option<&'a str>,
    },
    /// A build that must finish before the tests can run started or ended.
    Build {
        target: &'a str,
        part: Option<&'a str>,
        active: bool,
    },
    /// The first failure's neighbourhood is about to run, in a target or one of its parts.
    Around {
        target: &'a str,
        part: Option<&'a str>,
    },
    /// A selected target ended, with the status its judged report gives. It is an observation
    /// for progress views; the run's report stays the record that is judged.
    End(&'a str, crate::TargetStatus),
    /// A step that a target needs is about to run, or ended, and then whether it passed.
    Step(&'a str, Option<bool>),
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
    pub folders: Folders<'a>,
}

/// What one target's drive gives.
pub struct Driven {
    pub evidence: Evidence,
    pub tool: Option<String>,
    /// The runner can run a chosen case.
    pub filterable: bool,
    pub built: Built,
    /// What the project's skip list did.
    pub skip_list: SkipList,
}

/// The sink that keeps streamed results as the runner gave them, for the judge, and passes each
/// one on masked, as progress.
struct Collect<'p> {
    target: String,
    results: Vec<CaseResult>,
    progress: &'p mut dyn FnMut(Event<'_>),
    launcher: &'p Launcher,
    filterable: bool,
    folders: Folders<'p>,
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
    fn building(&mut self, active: bool) {
        (self.progress)(Event::Build {
            target: &self.target,
            part: None,
            active,
        });
    }

    fn case(&mut self, result: CaseResult) {
        (self.progress)(Event::Case(CaseEvent {
            target: &self.target,
            part: None,
            result: &masked(self.launcher, &result),
            filterable: self.filterable,
            log: self.launcher.log_path(),
            folders: self.folders,
        }));
        self.results.push(result);
    }
}

/// Drives one target and gathers its evidence.
pub fn drive<R: Runner + ?Sized>(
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
        progress,
        launcher: ctx.launcher,
        filterable: caps.filter,
        folders: Folders::of(ctx.root, ctx.run),
    };
    let files = crate::contract::SuiteFiles::new(ctx.root, ctx.run);
    let resolved = filter.and_then(|f| files.resolve(f));
    let filter = resolved.as_ref().or(filter);
    let mut executed = runner.execute(ctx, filter, phase, &mut sink);
    let rows = executed.end.as_ref().and_then(|end| end.report.rows());
    let rows = rows.unwrap_or(&sink.results);
    let (skip_list, ran) = SkipList::read(ctx.run, ctx.left_out, rows);
    executed.faults.extend(ran);
    let (mut selection, unmatched) = selected(
        ctx.target,
        caps.grain,
        filter,
        executed.inventory,
        executed.end.as_ref(),
    );
    if let (Some(filter), Listing::Missed(miss)) = (filter, &mut selection) {
        files.suggest(filter, ctx.whole_target(), miss);
    }
    if matches!(&selection, Listing::Cases(cases) if cases.is_empty())
        && filter.is_none()
        && sink.results.is_empty()
        && ctx.left_out.is_empty()
        && executed.end.as_ref().is_some_and(empty_report)
        && whole_suite(&ctx.run.kind)
    {
        selection = Listing::Untested(Vec::new());
    }
    let tool = executed.tool.shown();
    Driven {
        evidence: Evidence {
            target: ctx.target.to_owned(),
            selection,
            unmatched,
            end: executed.end,
            tool: executed.tool,
            tool_required: caps.grain == Grain::Case,

            streamed: sink.results,
            faults: executed.faults,
            warnings: executed.warnings,
            cut: Vec::new(),
            budget: ctx.run.budget,
            pressure: Pressure::NotApplicable,
        },
        tool,
        filterable: caps.filter,
        built: executed.built,
        skip_list,
    }
}

/// A successful empty inventory is evidence. Missing output and skipped cases are not.
fn empty_report(end: &RunEnd) -> bool {
    end.no_cases
        && end.exit == Some(0)
        && !end.killed
        && !end.crashed
        && end.report.rows().is_some_and(<[_]>::is_empty)
}

/// A filter or a restricted program list can hide real tests.
fn whole_suite(kind: &fastgate_workspace::config::RunKind) -> bool {
    use fastgate_workspace::config::{RunKind, project::RunIgnored};
    match kind {
        RunKind::Rust(rust) => {
            !rust.doc_only
                && rust.build.targets.is_default()
                && rust.names.is_empty()
                && rust.case_prefixes.is_empty()
                && rust.flags.is_empty()
                && rust.run_ignored != RunIgnored::Only
        }
        RunKind::Go(go) => go.packages == ["./..."],
        RunKind::Suite(suite) => suite.paths.is_empty() && suite.args.is_empty(),
        _ => false,
    }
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

/// The cases the target is judged on, by the IDs the runner gave, narrowed by the filter, and the
/// texts of a filter of several that took none of them. The filter is matched on those IDs, the
/// IDs the runner itself was filtered on. A whole-grain runner checked the filter itself, and
/// learns its cases from its report.
fn selected(
    target: &str,
    grain: Grain,
    filter: Option<&Filter>,
    inventory: Listing,
    end: Option<&RunEnd>,
) -> (Listing, Vec<String>) {
    let Listing::Cases(mut cases) = inventory else {
        return (inventory, Vec::new());
    };
    let left_over = |cases: &[CaseId]| filter.map_or_else(Vec::new, |f| left_over(cases, f, grain));
    if grain == Grain::Whole {
        extend_from_report(&mut cases, end);
        let left = left_over(&cases);
        return (Listing::Cases(cases), left);
    }
    match filter {
        Some(f) => match narrow(target, &cases, f, grain) {
            Ok(hits) => (Listing::Cases(hits), left_over(&cases)),
            Err(miss) => (Listing::Missed(*miss), Vec::new()),
        },
        None => (Listing::Cases(cases), Vec::new()),
    }
}

/// The texts of a filter of several that take none of `cases`, by the same rule as [`narrow`].
pub(crate) fn left_over(cases: &[CaseId], filter: &Filter, grain: Grain) -> Vec<String> {
    filter.unmatched(cases, |id| filter.reads(grain, id))
}

/// The cases `filter` takes, or an error that names the closest ones: by name for a text filter,
/// by whole ID for one case. The error holds the IDs as given; it is masked with the verdict.
pub(crate) fn narrow(
    target: &str,
    cases: &[CaseId],
    filter: &Filter,
    grain: Grain,
) -> fastgate_diag::Result<Vec<CaseId>> {
    let taken = cases.iter().filter(|id| filter.takes(grain, id));
    let hits: Vec<CaseId> = taken.cloned().collect();
    if !hits.is_empty() {
        return Ok(hits);
    }
    let nearest = |name: &str| {
        let each = filter
            .texts()
            .iter()
            .map(|text| strsim::jaro_winkler(text, name));
        each.fold(0.0, f64::max)
    };
    let mut scored: Vec<(f64, &CaseId)> = cases
        .iter()
        .map(|c| (nearest(filter.reads(grain, c)), c))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut d = Diagnostic::error(
        &code::FILTER_MATCHES_NOTHING,
        format!(
            "target `{target}`: {} matches none of its {} case(s)",
            filter.shown(|text| format!("`{text}`")),
            cases.len()
        ),
    );
    for (_, c) in scored.iter().take(5) {
        d = d.note(format!("closest: {}", c.0));
    }
    Err(Box::new(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filter_keeps_matching_cases_or_names_the_closest() {
        let cases: Vec<CaseId> = ["b lease_expires", "b lease_renews", "b other"]
            .map(|s| CaseId(s.into()))
            .to_vec();
        let holds = |t: &str| Filter::Holds(vec![t.into()]);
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

    #[test]
    fn several_texts_keep_the_cases_of_each_and_name_the_ones_left_over() {
        let cases: Vec<CaseId> = ["b lease_expires", "b lease_renews", "b other"]
            .map(|s| CaseId(s.into()))
            .to_vec();
        let texts = |ts: &[&str]| Filter::Holds(ts.iter().map(|t| (*t).to_owned()).collect());
        let both = texts(&["renews", "other"]);
        let hits = narrow("t", &cases, &both, Grain::Case).expect("two");
        assert_eq!(
            hits,
            [CaseId("b lease_renews".into()), CaseId("b other".into())]
        );
        assert!(left_over(&cases, &both, Grain::Case).is_empty());
        let typo = texts(&["renews", "othr"]);
        assert_eq!(
            narrow("t", &cases, &typo, Grain::Case).expect("one").len(),
            1
        );
        assert_eq!(left_over(&cases, &typo, Grain::Case), ["othr"]);
        let none = texts(&["zz", "qq"]);
        let d = narrow("t", &cases, &none, Grain::Case).expect_err("none");
        assert_eq!(
            d.cause,
            "target `t`: --filter `zz` --filter `qq` matches none of its 3 case(s)"
        );
    }
}
