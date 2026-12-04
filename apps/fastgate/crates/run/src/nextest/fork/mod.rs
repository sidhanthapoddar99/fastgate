//! Assemble the bundled runner's inputs and supervise the scheduler under the target launcher.

pub(super) mod build;
pub(crate) mod case_records;
mod collector;
pub(super) mod native;
mod producer;
mod profile;
mod results;
mod subset;
mod supervise;
mod wire;

use super::capacity::Plan;
use super::{NextestRunner, Pass, Schedule};
use crate::contract::{Executed, Filter, Listing, ResultSink, RunCtx, RunEnd, ToolObservation};
use crate::folder::Folder;
use crate::session::{Move, Phase};
use fastgate_diag::{Diagnostic, codes::run as code};

pub(super) enum Attempt {
    Executed(Box<Executed>),
    Unavailable(String),
}

pub(super) fn execute(
    runner: &NextestRunner<'_>,
    pass: &Pass<'_>,
    filter: Option<&Filter>,
    phase: &mut Phase,
    sink: &mut dyn ResultSink,
    capacity: Option<Plan>,
) -> Attempt {
    if !pass.ctx.launcher.scoped() {
        return Attempt::Unavailable("the target has no verified cgroup".into());
    }
    if pass.ctx.launcher.has_sealed_writes() {
        return Attempt::Unavailable(
            "the sealed write boundary does not allow delegated case cgroups".into(),
        );
    }
    let exe = match std::env::current_exe()
        .ok()
        .and_then(|path| path.into_os_string().into_string().ok())
    {
        Some(exe) => exe,
        None => {
            return Attempt::Unavailable(
                "the bundled scheduler's executable is unavailable".into(),
            );
        }
    };
    match supervise::supervised(runner, pass, filter, phase, sink, exe, capacity) {
        Ok(attempt) => attempt,
        Err(fault) => Attempt::Executed(Box::new(Executed::stopped(*fault))),
    }
}

struct Completed {
    exit: i32,
    selected: Vec<crate::CaseId>,
    first_failure: Option<crate::CaseId>,
    warning: Option<String>,
    case_evidence: Option<[u8; 32]>,
    record_cases: bool,
    /// The failures the target log already holds from the live case lines.
    logged: super::logged::Logged,
}

impl Completed {
    fn finish(
        self,
        runner: &NextestRunner<'_>,
        pass: &Pass<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        folder: &Folder,
    ) -> Executed {
        let mut faults = Vec::new();
        let report = results::report(pass, folder, &mut faults);
        self.logged.report(pass.ctx, &report);
        let mut cases = match runner.schedule {
            Schedule::Around(ids) => ids.to_vec(),
            _ => self.selected,
        };
        if matches!(runner.schedule, Schedule::FailFast)
            && let Some(first) = self.first_failure
        {
            phase.advance(Move::Failure);
            phase.advance(Move::Drained);
            cases = results::reconcile(
                pass,
                cases,
                filter,
                phase,
                Some(first),
                &report,
                &mut faults,
            );
        }
        let warnings = self
            .warning
            .into_iter()
            .map(|why| Diagnostic::warning(&code::NEXTEST_CONFIG, pass.ctx.launcher.redact(&why)))
            .collect();
        let rust_cases = if self.record_cases && faults.is_empty() {
            let evidence = self
                .case_evidence
                .and_then(|digest| read_case_evidence(pass.ctx, folder, digest, &cases, &report));
            if evidence.is_none() {
                pass.ctx
                    .launcher
                    .note("Rust case recording withheld incomplete evidence");
            }
            evidence
        } else {
            None
        };
        Executed {
            inventory: Listing::Cases(cases),
            tool: tool(),
            end: Some(RunEnd {
                exit: Some(self.exit),
                killed: false,
                report,
                crashed: false,
                no_cases: self.exit == super::NO_TESTS_RUN,
            }),
            faults,
            warnings,
            prior_attempts: Vec::new(),
            rust_cases,
        }
    }
}

fn read_case_evidence(
    ctx: &RunCtx<'_>,
    folder: &Folder,
    digest: [u8; 32],
    cases: &[crate::CaseId],
    report: &crate::contract::Report,
) -> Option<Box<crate::contract::RustCaseEvidence>> {
    use crate::case::Reported;
    let mut evidence = wire::read_cases(folder, digest)?;
    let crate::contract::Report::Read(rows) = report else {
        return None;
    };
    let selected: std::collections::BTreeSet<_> = cases.iter().collect();
    if selected.len() != cases.len() || evidence.started_unix_ns <= 0 {
        return None;
    }
    let passed: std::collections::BTreeSet<_> = rows
        .iter()
        .filter(|row| row.reported == Reported::Passed && !row.retried())
        .map(|row| &row.id)
        .collect();
    let mut unique = std::collections::BTreeSet::new();
    if !evidence
        .cases
        .iter()
        .all(|record| unique.insert(&record.id))
    {
        return None;
    }
    let executables: std::collections::BTreeSet<_> = evidence
        .executables
        .iter()
        .map(|stamp| stamp.key().0)
        .collect();
    evidence.cases.retain(|record| {
        selected.contains(&record.id)
            && passed.contains(&record.id)
            && record.executable.is_absolute()
            && executables.contains(record.executable.as_path())
    });
    ctx.launcher.note(&format!(
        "Rust case recording retained {} of {} selected cases",
        evidence.cases.len(),
        cases.len()
    ));
    #[cfg(feature = "test-scratch")]
    fixture_receipt(ctx, &evidence);
    Some(Box::new(evidence))
}

#[cfg(feature = "test-scratch")]
fn fixture_receipt(ctx: &RunCtx<'_>, evidence: &crate::contract::RustCaseEvidence) {
    if !std::env::var_os("FG_TEST_RUST_CASE_RECEIPT").is_some_and(|value| value == "1") {
        return;
    }
    let log = ctx.launcher.log_path();
    if let Some((dir, name)) = log.parent().zip(log.file_stem().and_then(|s| s.to_str()))
        && let Ok(folder) = Folder::open_private(dir)
    {
        let _ = wire::write(
            &folder,
            &format!("{name}.cases.json"),
            &case_records::fixture(evidence),
        );
    }
}

fn tool() -> ToolObservation {
    ToolObservation::Read(format!("fastgate nextest {}", profile::VERSION))
}

fn failed(ctx: &RunCtx<'_>, why: impl AsRef<str>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::CANNOT_START,
        format!(
            "target `{}`: {}; see {}",
            ctx.target,
            ctx.launcher.redact(why.as_ref()),
            ctx.launcher.log_path().display()
        ),
    ))
}
