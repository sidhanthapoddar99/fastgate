//! Translate the scheduler's case events and check its final JUnit evidence.

use super::super::{NO_TESTS_RUN, Pass, TEST_RUN_FAILED, docs};
use super::{collector::Collector, profile, wire};
use crate::case::output::Output;
use crate::case::{CaseId, Reported, junit};
use crate::contract::{Filter, Report};
use crate::folder::Folder;
use crate::session::{Move, NativeStop, Phase};
use fastgate_config::project::RunIgnored;
use fastgate_diag::{Diagnostic, codes::run as code};
use nextest_runner::config::core::EvaluatableProfile;
use nextest_runner::errors::{DisplayErrorChain, ErrorList};
use nextest_runner::list::TestInstanceId;
use nextest_runner::managed::Managed;
use nextest_runner::metadata::MismatchReason;
use nextest_runner::reporter::UnitErrorDescription;
use nextest_runner::reporter::aggregator::junit::MetadataJunit;
use nextest_runner::reporter::events::{
    ChildErrorDescription, ChildExecutionOutputDescription, ChildOutputDescription,
    ExecutionDescription, ExecutionResultDescription, ReporterEvent, RunOutcome, TestEventKind,
    UnitKind,
};
use nextest_runner::run_mode::NextestRunMode;
use nextest_runner::runner::TestRunner;
use std::collections::BTreeSet;

pub(super) fn case_id(id: TestInstanceId<'_>) -> CaseId {
    CaseId(id.to_string())
}

pub(super) fn run(
    running: TestRunner<'_>,
    profile: &EvaluatableProfile<'_>,
    managed: Managed,
    selected: Vec<CaseId>,
    subset_applied: Option<&crate::contract::CaseSubset>,
    warning: Option<String>,
    recording: Option<(&Collector, &Folder)>,
) -> wire::Reply {
    let mut evidence = Evidence::default();
    let mut junit = profile
        .junit()
        .map(|config| MetadataJunit::new(NextestRunMode::Test, config));
    let outcome = running.try_execute(|event| -> Result<(), String> {
        if let ReporterEvent::Test(event) = event {
            if let Some(row) = evidence.event(&event.kind) {
                if recording.is_some() && row.reported == Reported::Passed {
                    evidence.passed.insert(row.id.clone());
                }
                let text = serde_json::to_string(&row).map_err(|why| why.to_string())?;
                use std::io::Write;
                writeln!(std::io::stdout().lock(), "{}{text}", wire::CASE_LINE)
                    .map_err(|why| why.to_string())?;
            }
            if let Some(junit) = &mut junit {
                junit.write_event(event).map_err(|why| why.to_string())?;
            }
        }
        Ok(())
    });
    if let Err(why) = managed.close(crate::process::GRACE) {
        return incomplete(format!("the native case capture did not settle: {why:?}"));
    }
    if let Some(case) = evidence.missing {
        return incomplete(format!("test `{case}` has no verified exit status"));
    }
    let exit = match outcome {
        Ok(RunOutcome::Success) => 0,
        Ok(RunOutcome::NoTestsRun) => NO_TESTS_RUN,
        Ok(RunOutcome::Failed { .. }) => TEST_RUN_FAILED,
        Ok(RunOutcome::Cancelled { .. }) => {
            return incomplete("native execution was interrupted".into());
        }
        Err(why) => return incomplete(format!("native execution did not settle: {why:?}")),
    };
    let subset_applied = subset_applied.cloned().map(|mut applied| {
        if exit == 0
            && recording.is_none_or(|(collector, _)| !collector.no_shared_writes(&selected))
        {
            applied.refuse_omissions();
        }
        Box::new(applied)
    });
    let case_evidence = recording
        .filter(|_| {
            subset_applied
                .as_deref()
                .is_none_or(|plan| !plan.needs_whole_run())
        })
        .and_then(|(collector, folder)| collector.finish(folder, &selected, &evidence.passed));
    wire::Reply::Completed {
        exit,
        selected,
        subset_applied,
        first_failure: evidence.first,
        warning,
        case_evidence,
    }
}

fn incomplete(reason: String) -> wire::Reply {
    wire::Reply::Incomplete { reason }
}

#[derive(Default)]
struct Evidence {
    first: Option<CaseId>,
    missing: Option<CaseId>,
    passed: BTreeSet<CaseId>,
}

impl Evidence {
    fn event(&mut self, kind: &TestEventKind<'_>) -> Option<wire::Event> {
        let (test_instance, run_statuses) = match kind {
            TestEventKind::TestFinished {
                test_instance,
                run_statuses,
                ..
            } => (test_instance, run_statuses),
            TestEventKind::TestSkipped {
                test_instance,
                reason: MismatchReason::Ignored,
                ..
            } => {
                let id = case_id(*test_instance);
                return Some(wire::Event::new(id, Reported::Skipped, None));
            }
            _ => return None,
        };
        let status = run_statuses.last_status();
        let success = matches!(
            run_statuses.describe(),
            ExecutionDescription::Success { .. }
        );
        let id = case_id(*test_instance);
        let reported = self.reported(&id, &status.result, success);
        let mut event = wire::Event::new(id, reported, Some(status.time_taken));
        event.message = leak_note(&status.result);
        if matches!(reported, Reported::Failed | Reported::TimedOut) {
            let description = UnitErrorDescription::new(UnitKind::Test, &status.output);
            let (errors, streams) = match &status.output {
                ChildExecutionOutputDescription::Output { errors, output, .. } => {
                    (errors.as_ref(), Some(output))
                }
                ChildExecutionOutputDescription::StartError(_) => (None, None),
            };
            (event.output, event.output_bytes_dropped) = captured(&description, errors, streams);
        }
        Some(event)
    }

    fn reported(
        &mut self,
        id: &CaseId,
        result: &ExecutionResultDescription,
        success: bool,
    ) -> Reported {
        let reported = match result {
            ExecutionResultDescription::ExecFail => {
                self.missing.get_or_insert(id.clone());
                Reported::Failed
            }
            ExecutionResultDescription::Timeout { .. } => Reported::TimedOut,
            _ if success => Reported::Passed,
            _ => Reported::Failed,
        };
        if matches!(reported, Reported::Failed | Reported::TimedOut) {
            self.first.get_or_insert(id.clone());
        }
        reported
    }
}

fn leak_note(result: &ExecutionResultDescription) -> Option<String> {
    let leaked = matches!(
        result,
        ExecutionResultDescription::Leak { .. }
            | ExecutionResultDescription::Fail { leaked: true, .. }
    );
    leaked.then(|| "leaked a descendant or output handle; retirement verified".to_owned())
}

/// A failed case's captured text: the errors met reading its output, its panic and any abort,
/// then standard output and standard error, each part once. Everything its report row holds is
/// here, because both come from this event. A start error never reaches the report, because it
/// leaves the run incomplete. Text past the live line's limit is cut back to the last whole line,
/// because the log's mask matches a secret, or each line of one, only whole.
fn captured(
    description: &UnitErrorDescription<'_>,
    errors: Option<&ErrorList<ChildErrorDescription>>,
    streams: Option<&ChildOutputDescription>,
) -> (String, usize) {
    let chains: Vec<String> = errors
        .map(|errors| DisplayErrorChain::new(errors).to_string())
        .into_iter()
        .chain(
            description
                .child_process_error_list()
                .map(|errors| DisplayErrorChain::new(errors).to_string()),
        )
        .collect();
    let mut parts: Vec<&str> = chains.iter().map(String::as_str).collect();
    match streams {
        Some(ChildOutputDescription::Split { stdout, stderr }) => parts.extend(
            [stdout, stderr]
                .into_iter()
                .flatten()
                .map(|stream| stream.as_str_lossy()),
        ),
        Some(ChildOutputDescription::Combined { output }) => parts.push(output.as_str_lossy()),
        Some(ChildOutputDescription::NotLoaded) | None => {}
    }
    let mut text = Output::<{ wire::LIVE_OUTPUT }>::default();
    let mut kept: Vec<&str> = Vec::new();
    for part in parts.into_iter().filter(|part| !part.is_empty()) {
        if kept.contains(&part) {
            continue;
        }
        if kept.last().is_some_and(|last| !last.ends_with('\n')) {
            text.push("\n");
        }
        text.push(part);
        kept.push(part);
    }
    whole_lines(text.finish())
}

fn whole_lines((mut text, mut dropped): (String, usize)) -> (String, usize) {
    if dropped > 0 {
        let keep = text.rfind('\n').map_or(0, |end| end + 1);
        dropped += text.len() - keep;
        text.truncate(keep);
    }
    (text, dropped)
}

pub(super) fn report(pass: &Pass<'_>, producer: &Folder, faults: &mut Vec<Diagnostic>) -> Report {
    let ctx = pass.ctx;
    match junit::read_copy(
        producer,
        profile::JUNIT,
        ctx.folder,
        "fork.junit.json",
        junit::CaseNames::AsReported,
        &|text| ctx.launcher.redact(text),
    ) {
        Ok(Some(mut rows)) => {
            if let fastgate_config::RunKind::Nextest(settings) = &ctx.run.kind
                && settings.run_ignored == RunIgnored::Only
            {
                rows.retain(|row| row.reported != Reported::Skipped);
            }
            Report::Read(rows)
        }
        Ok(None) => Report::Missing,
        Err(why) => {
            let why = ctx.launcher.redact(&why);
            faults.push(Diagnostic::error(&code::REPORT_DISAGREES, why.clone()));
            Report::Unreadable(why)
        }
    }
}

pub(super) fn reconcile(
    pass: &Pass<'_>,
    cases: Vec<CaseId>,
    requested: Option<&Filter>,
    phase: &mut Phase,
    first: Option<CaseId>,
    report: &Report,
    faults: &mut Vec<Diagnostic>,
) -> Vec<CaseId> {
    let mut stop = NativeStop {
        first,
        remaining: None,
    };
    let Some(rows) = report.rows().filter(|_| faults.is_empty()) else {
        phase.advance(Move::Reconciled(stop));
        return cases;
    };
    let finished: BTreeSet<_> = rows
        .iter()
        .filter(|row| row.reported != Reported::Skipped)
        .map(|row| &row.id)
        .collect();
    let (ran, mut remaining): (Vec<_>, Vec<_>) =
        cases.into_iter().partition(|id| finished.contains(id));
    let fastgate_config::RunKind::Nextest(settings) = &pass.ctx.run.kind else {
        unreachable!("native runner has a nextest target");
    };
    if docs::enabled(settings, requested) {
        match docs::inventory(settings, pass.ctx) {
            Ok(cases) => remaining.extend(cases),
            Err(why) => {
                faults.push(*why);
                phase.advance(Move::Reconciled(stop));
                return ran;
            }
        }
    }
    stop.remaining = Some(remaining);
    phase.advance(Move::Reconciled(stop));
    ran
}

#[cfg(test)]
mod tests {
    use super::whole_lines;

    #[test]
    fn a_cut_failure_text_keeps_only_whole_lines() {
        let cut = ("first line\nsecret pre".to_owned(), 7);
        assert_eq!(whole_lines(cut), ("first line\n".to_owned(), 17));
        assert_eq!(
            whole_lines(("no newline".to_owned(), 1)),
            (String::new(), 11)
        );
        let whole = ("ends mid line".to_owned(), 0);
        assert_eq!(whole_lines(whole.clone()), whole);
    }
}
