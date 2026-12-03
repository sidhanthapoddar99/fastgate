//! Assemble the bundled runner's inputs and supervise the scheduler under the target launcher.

pub(super) mod build;
pub(crate) mod case_records;
mod collector;
pub(super) mod native;
mod producer;
mod profile;
mod results;
mod wire;

use super::capacity::Plan;
use super::{BUILD_FAILED, NextestRunner, Pass, Schedule};
use crate::contract::{Executed, Filter, Listing, ResultSink, RunCtx, RunEnd, ToolObservation};
use crate::folder::{Folder, Producer};
use crate::process::Retire;
use crate::session::{Move, Phase};
use fastgate_diag::{Diagnostic, Result, codes::run as code};
use fastgate_process::deadline::MonotonicDeadline;
use std::time::{Duration, Instant};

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
    match supervised(runner, pass, filter, phase, sink, exe, capacity) {
        Ok(attempt) => attempt,
        Err(fault) => Attempt::Executed(Box::new(Executed::stopped(*fault))),
    }
}

fn supervised(
    runner: &NextestRunner<'_>,
    pass: &Pass<'_>,
    filter: Option<&Filter>,
    phase: &mut Phase,
    sink: &mut dyn ResultSink,
    exe: String,
    capacity: Option<Plan>,
) -> Result<Attempt> {
    let ctx = pass.ctx;
    let deadline = Instant::now()
        .checked_add(ctx.run.timeout)
        .ok_or_else(|| failed(ctx, "the target deadline overflowed"))?;
    let producer = Producer::create(ctx.scratch, ctx.launcher)?;
    let record_cases = filter.is_none()
        && !matches!(runner.schedule, Schedule::Around(_))
        && ctx.launcher.records_rust_cases();
    stage(
        runner,
        pass,
        filter,
        &producer.folder,
        deadline,
        capacity,
        record_cases,
    )?;
    let path = producer
        .folder
        .path()
        .to_str()
        .ok_or_else(|| failed(ctx, "the native runner input path is not UTF-8"))?;
    let mut argv = Vec::new();
    use fastgate_process::process::scope;
    if record_cases
        && let Ok(fences) = std::env::var(scope::CTL_FENCE_COPIES_ENV)
        && !fences.is_empty()
    {
        argv.extend(scope::scheduler_prefix(fences));
    }
    argv.extend([exe, wire::COMMAND.into(), path.into()]);
    let reply = observe(ctx, &producer.folder, &argv, deadline, sink)?;
    match reply {
        wire::Reply::Unavailable { reason } => Ok(Attempt::Unavailable(reason)),
        wire::Reply::Unbuilt { reason } => Ok(Attempt::Executed(Box::new(Executed {
            inventory: Listing::Unbuilt(*super::fault::failed(ctx, &reason, Some(BUILD_FAILED))),
            tool: tool(),
            end: Some(RunEnd {
                exit: Some(BUILD_FAILED),
                killed: false,
                report: crate::contract::Report::Missing,
                crashed: false,
                no_cases: false,
            }),
            faults: Vec::new(),
            warnings: Vec::new(),
            prior_attempts: Vec::new(),
            rust_cases: None,
        }))),
        wire::Reply::Incomplete { reason } => Err(failed(ctx, reason)),
        wire::Reply::Completed {
            exit,
            selected,
            first_failure,
            warning,
            case_evidence,
        } => {
            if ctx.launcher.captures_artifacts()
                && let Ok(stamps) = wire::read(&producer.folder, wire::EXECUTABLES)
            {
                ctx.launcher.keep_executables(stamps);
            }
            let result = Completed {
                exit,
                selected,
                first_failure,
                warning,
                case_evidence,
                record_cases,
            };
            Ok(Attempt::Executed(Box::new(result.finish(
                runner,
                pass,
                filter,
                phase,
                &producer.folder,
            ))))
        }
    }
}

fn stage(
    runner: &NextestRunner<'_>,
    pass: &Pass<'_>,
    filter: Option<&Filter>,
    folder: &Folder,
    deadline: Instant,
    capacity: Option<Plan>,
    record_cases: bool,
) -> Result<()> {
    let ctx = pass.ctx;
    let mut width = crate::test_width(runner.settings.threads, ctx.width);
    if let Some(plan) = &capacity {
        let (_, maximum) = plan.limits(width).map_err(|why| failed(ctx, why))?;
        width = maximum;
    }
    let request = wire::Request {
        cargo: build::Cargo::new(ctx, runner.settings),
        artifact_root: ctx
            .launcher
            .captures_artifacts()
            .then(|| ctx.root.to_owned()),
        deadline: MonotonicDeadline::from_instant(deadline)
            .ok_or_else(|| failed(ctx, "the native runner deadline could not be shared"))?,
        case_cap: ctx.case_cap().unwrap_or(ctx.run.timeout),
        width: width as usize,
        capacity,
        case_recording: record_cases.then(|| ctx.root.to_owned()),
        config_filter: runner.settings.filter.clone(),
        filter: filter.cloned(),
        run_ignored: runner.settings.run_ignored,
        fail_fast: matches!(runner.schedule, Schedule::FailFast),
        around: match runner.schedule {
            Schedule::Around(ids) => Some(ids.to_vec()),
            _ => None,
        },
    };
    if !ctx.case_order.is_empty()
        && let Err(why) = wire::write(folder, wire::ORDER, ctx.case_order)
    {
        ctx.launcher.note(&format!(
            "could not stage case history: {}",
            ctx.launcher.redact(&why)
        ));
    }
    profile::write(pass, folder)
        .and_then(|()| wire::write(folder, wire::REQUEST, &request))
        .map_err(|why| failed(ctx, why))
}

fn observe(
    ctx: &RunCtx<'_>,
    folder: &Folder,
    argv: &[String],
    deadline: Instant,
    sink: &mut dyn ResultSink,
) -> Result<wire::Reply> {
    let mut saw_case = false;
    let mut invalid = false;
    let ended = ctx.launcher.run_delegated(
        argv,
        &crate::rust_runner_env(),
        remaining(ctx, deadline)?,
        &mut |line| {
            let Some(text) = line.strip_prefix(wire::CASE_LINE) else {
                return true;
            };
            saw_case = true;
            match serde_json::from_str::<wire::Event>(text) {
                Ok(event) => {
                    let case = event.case();
                    if let Some(message) = &case.message {
                        ctx.launcher.note(&format!("{}: {message}", case.id));
                    }
                    sink.case(case);
                }
                Err(_) => invalid = true,
            }
            false
        },
    );
    let retirement = ctx.launcher.freeze()?;
    let ended = ended?;
    if retirement != Retire::Clean || ended.killed || invalid {
        return Err(failed(
            ctx,
            "the native scheduler did not return complete evidence",
        ));
    }
    let reply: wire::Reply = wire::read(folder, wire::REPLY).map_err(|why| failed(ctx, why))?;
    if ended.exit != Some(reply.exit())
        || (saw_case
            && matches!(
                reply,
                wire::Reply::Unavailable { .. } | wire::Reply::Unbuilt { .. }
            ))
    {
        return Err(failed(
            ctx,
            "the native scheduler's receipt disagrees with its exit or case events",
        ));
    }
    Ok(reply)
}

struct Completed {
    exit: i32,
    selected: Vec<crate::CaseId>,
    first_failure: Option<crate::CaseId>,
    warning: Option<String>,
    case_evidence: Option<[u8; 32]>,
    record_cases: bool,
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
        super::log_report(pass.ctx, None, &report);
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
        let _ = wire::write_cases(&folder, &format!("{name}.cases.json"), evidence);
    }
}

fn tool() -> ToolObservation {
    ToolObservation::Read(format!("fastgate nextest {}", profile::VERSION))
}

fn remaining(ctx: &RunCtx<'_>, deadline: Instant) -> Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| {
            failed(
                ctx,
                "the target reached its deadline before the next producer",
            )
        })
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
