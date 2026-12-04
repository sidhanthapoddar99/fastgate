//! Translate the scheduler's case events and check its final JUnit evidence.

use super::super::{NO_TESTS_RUN, Pass, TEST_RUN_FAILED, docs};
use super::{collector::Collector, profile, wire};
use crate::case::{CaseId, Reported, junit};
use crate::contract::{Filter, Report};
use crate::folder::Folder;
use crate::session::{Move, NativeStop, Phase};
use fastgate_config::project::RunIgnored;
use fastgate_diag::{Diagnostic, codes::run as code};
use nextest_runner::config::core::EvaluatableProfile;
use nextest_runner::list::TestInstanceId;
use nextest_runner::managed::Managed;
use nextest_runner::metadata::MismatchReason;
use nextest_runner::reporter::aggregator::junit::MetadataJunit;
use nextest_runner::reporter::events::{
    ExecutionDescription, ExecutionResultDescription, ReporterEvent, RunOutcome, TestEventKind,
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
        if (exit == 0 || applied.mode() == crate::contract::RustCaseMode::RetiredExecutables)
            && recording.is_none_or(|(collector, _)| !collector.supports_omissions(&selected))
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
        let (id, reported, duration, message) = match kind {
            TestEventKind::TestFinished {
                test_instance,
                run_statuses,
                ..
            } => {
                let id = case_id(*test_instance);
                let status = run_statuses.last_status();
                let reported = match &status.result {
                    ExecutionResultDescription::ExecFail => {
                        self.missing.get_or_insert(id.clone());
                        Reported::Failed
                    }
                    ExecutionResultDescription::Timeout { .. } => Reported::TimedOut,
                    _ if matches!(
                        run_statuses.describe(),
                        ExecutionDescription::Success { .. }
                    ) =>
                    {
                        Reported::Passed
                    }
                    _ => Reported::Failed,
                };
                if matches!(reported, Reported::Failed | Reported::TimedOut) {
                    self.first.get_or_insert(id.clone());
                }
                let leaked = matches!(
                    status.result,
                    ExecutionResultDescription::Leak { .. }
                        | ExecutionResultDescription::Fail { leaked: true, .. }
                );
                let message = leaked.then(|| {
                    "leaked a descendant or output handle; retirement verified".to_owned()
                });
                (id, reported, Some(status.time_taken), message)
            }
            TestEventKind::TestSkipped {
                test_instance,
                reason: MismatchReason::Ignored,
                ..
            } => (case_id(*test_instance), Reported::Skipped, None, None),
            _ => return None,
        };
        Some(wire::Event {
            id,
            reported,
            duration,
            message,
        })
    }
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
