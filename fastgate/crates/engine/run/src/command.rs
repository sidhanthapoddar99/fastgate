//! The `command` runner: any program, judged by its exit status. Without a report the whole command
//! is one case, named after the target. With a report, each test in it is a case, and the exit
//! status is judged beside them, never as a case of its own.

pub mod gradle;
pub mod per_file;

use crate::case::output::Output;
use crate::case::{CaseId, CaseResult, Reported};
use crate::contract::{
    Capabilities, Executed, Filter, Grain, Listing, Report, ResultSink, RunCtx, RunEnd, Runner,
};
use crate::database::{Databases, TargetDatabase, on_copy};
use crate::folder::Producer;
use crate::junit;
use crate::process::{Ended, Launcher, On};
use fastgate_base::env::JUNIT_ENV;
use fastgate_base::process::ending::{crash, signal_name};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_workspace::config::RunKind;
use std::path::Path;
use std::time::{Duration, Instant};

/// The argument text a command's report path replaces.
pub const JUNIT_PLACEHOLDER: &str = "{junit}";
/// The report's name in the target's folder.
const REPORT: &str = "junit.xml";

/// The command runner for one target.
pub struct CommandRunner<'a> {
    pub argv: &'a [String],
    /// The command writes a JUnit report to the path fastgate gives it.
    pub junit: bool,
    /// Who serves the target's test database, when it names one.
    pub databases: Option<&'a dyn Databases>,
}

impl<'a> CommandRunner<'a> {
    pub fn of(kind: &'a RunKind) -> Option<Self> {
        match kind {
            RunKind::Command { argv, junit, .. } => Some(Self {
                argv,
                junit: *junit,
                databases: None,
            }),
            _ => None,
        }
    }

    /// Who serves the target's test database.
    pub fn served(mut self, databases: Option<&'a dyn Databases>) -> Self {
        self.databases = databases;
        self
    }

    /// The one case that stands for a command with no report.
    pub fn whole(target: &str) -> CaseId {
        CaseId(target.to_owned())
    }
}

impl Runner for CommandRunner<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::Whole,
            filter: false,
        }
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        _phase: &mut crate::session::Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        // A command runs whole or not at all, so a filter must name the target.
        if let Some(f) = filter
            && !f.matches(&Self::whole(ctx.target))
        {
            let mut miss = Executed::stopped(Diagnostic::error(
                &code::FILTER_MATCHES_NOTHING,
                format!(
                    "target `{}`: {} does not match it, and a command target runs whole",
                    ctx.target,
                    f.shown(|text| format!("`{text}`")),
                ),
            ));
            if let Listing::Unknown(d) = miss.inventory {
                miss.inventory = Listing::Missed(d);
            }
            return miss;
        }
        let Some(deadline) = ctx
            .launcher
            .resource_deadline
            .or_else(|| Instant::now().checked_add(ctx.run.timeout))
        else {
            let why = format!("target `{}`: its deadline overflowed", ctx.target);
            return Executed::stopped(Diagnostic::error(&code::CANNOT_START, why));
        };
        // The whole command is one launch, so it runs on one fresh copy of the target's database.
        let database = TargetDatabase::of(ctx, self.databases, move || deadline);
        let (ended, dropped) = {
            let _run = fastgate_base::trace::target_span("command_run", ctx.target);
            let launch = |copy: Option<&crate::database::Copy>| {
                self.run(ctx, sink, (ctx.launcher.on(copy), deadline))
            };
            let failed = |end: &RunEnd| end.exit != Some(0) || end.killed;
            on_copy(database.as_ref(), ctx.target, (launch, failed), || {
                ctx.launcher.freeze().is_ok()
            })
        };
        let mut faults: Vec<_> = dropped.into_iter().collect();
        faults.extend(
            database
                .as_ref()
                .map(TargetDatabase::close)
                .unwrap_or_default(),
        );
        let ended = match ended {
            Ok(end) => end,
            Err(d) => {
                let mut stopped = Executed::stopped(*d);
                stopped.faults = faults;
                return stopped;
            }
        };
        let cases = if self.junit {
            Vec::new()
        } else {
            vec![Self::whole(ctx.target)]
        };
        Executed::new(Listing::Cases(cases), Some(ended), faults)
    }

    /// The filter names the target, and then every case of its report runs.
    fn recalls(
        &self,
        (_, target): (&Path, &str),
        filter: &Filter,
        _: &CaseId,
        _: bool,
    ) -> Option<bool> {
        Some(filter.matches(&Self::whole(target)))
    }
}

impl CommandRunner<'_> {
    /// Runs the command; an error only when it could not be started.
    /// The command gets what is left of the target's time once its copy is ready, never more.
    fn run(
        &self,
        ctx: &RunCtx<'_>,
        sink: &mut dyn ResultSink,
        (on, deadline): (On<'_>, std::time::Instant),
    ) -> fastgate_diag::Result<RunEnd> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            let why = "the target's time ran out before its command started";
            return Err(Diagnostic::error(&code::CANNOT_START, why).into());
        }
        let argv = gradle::cold(self.argv);
        if !self.junit {
            return run_whole(ctx, on, &argv, (sink, ctx.case_cap().min(left)));
        }
        // A fresh path in the target's own folder: no other run reads or writes it, and fastgate
        // never removes a file it did not name.
        let producer = Producer::create(ctx.scratch, ctx.launcher)?;
        let path = producer.folder.path().join(REPORT);
        let shown = path.to_string_lossy().into_owned();
        let argv: Vec<String> = argv
            .iter()
            .map(|a| a.replace(JUNIT_PLACEHOLDER, &shown))
            .collect();
        let env = [(JUNIT_ENV.to_owned(), shown.clone())];
        let ended = on.run(&argv, &env, ctx.target_cap().min(left), &mut |_| true)?;
        let report = read_report(&producer, ctx.folder, ctx.launcher, &shown);
        for c in report.rows().unwrap_or_default() {
            // A command's report is the only place its failures are told, so each goes to the
            // log the failure view points at.
            if !matches!(c.reported, Reported::Passed | Reported::Skipped) {
                ctx.launcher.note(&c.log_block());
            }
            sink.case(c.clone());
        }
        Ok(RunEnd {
            exit: ended.exit,
            killed: ended.killed,
            report,
            // Any exit code may mean a failed case, but a signal fastgate did not send means
            // the command did not end on its own.
            crashed: ended.exit.is_none() && !ended.killed,
            no_cases: false,
        })
    }
}

fn read_report(
    producer: &Producer,
    folder: &fastgate_base::fs::claimed::Claimed,
    launcher: &Launcher,
    shown: &str,
) -> Report {
    let frozen = launcher.freeze();
    let kept = frozen.map_err(|d| d.cause).and_then(|_| {
        junit::read_copy(&producer.folder, REPORT, folder, "report.json", &|xml| {
            launcher.redact(xml)
        })
    });
    match kept {
        Ok(Some(rows)) => Report::Read(rows),
        Ok(None) => Report::Missing,
        Err(why) => Report::Unreadable(format!("the report {shown} is not a JUnit report: {why}")),
    }
}

fn run_whole(
    ctx: &RunCtx<'_>,
    on: On<'_>,
    argv: &[String],
    (sink, cap): (&mut dyn ResultSink, Duration),
) -> fastgate_diag::Result<RunEnd> {
    let ended = capture_whole(on, ctx.target, argv, cap)?;
    for row in ended.report.rows().unwrap_or_default() {
        sink.case(row.clone());
    }
    Ok(ended)
}

fn capture_whole(
    on: On<'_>,
    id: &str,
    argv: &[String],
    cap: Duration,
) -> fastgate_diag::Result<RunEnd> {
    const STREAM_LIMIT: usize = 128 * 1024;
    let mut stdout = Output::<STREAM_LIMIT>::default();
    let mut stderr = Output::<STREAM_LIMIT>::default();
    let launcher = on.launcher();
    let ended = on.run_capturing(
        argv,
        cap,
        &mut |line| stdout.push(&launcher.redact(line)),
        &mut |line| stderr.push(&launcher.redact(line)),
    )?;
    let mut end = whole_end(id, &ended);
    if let Report::Read(rows) = &mut end.report
        && let Some(row) = rows.first_mut()
        && row.reported != Reported::Passed
    {
        let (out, out_dropped) = stdout.finish();
        let (err, err_dropped) = stderr.finish();
        row.output = out;
        row.output.push_str(&err);
        row.output_bytes_dropped = out_dropped.saturating_add(err_dropped);
    }
    Ok(end)
}

/// How a command with no report ended: one case named `id`, its own time, its exit status as its
/// result. A command that crashed failed, and one that another signal ended has no result to trust.
pub fn whole_end(id: &str, ended: &Ended) -> RunEnd {
    let reported = match (ended.killed, ended.exit) {
        (true, _) => Reported::TimedOut,
        (false, Some(0)) => Reported::Passed,
        _ => Reported::Failed,
    };
    let mut whole = CaseResult::new(CaseId(id.to_owned()), reported, Some(ended.wall));
    whole.whole = true;
    // A command runs once, whatever it retries inside, and its exit status is its one result.
    whole.retries = (reported == Reported::Passed).then_some(0);
    if reported != Reported::Passed {
        whole.message = Some(match ended.exit {
            None if ended.killed => "the command was stopped at its time cap".to_owned(),
            _ => how(ended),
        });
    }
    RunEnd {
        exit: ended.exit,
        killed: ended.killed,
        report: Report::Read(vec![whole]),
        crashed: ended.exit.is_none() && !ended.killed && crash(None, ended.signal).is_none(),
        no_cases: false,
    }
}

/// How a command that failed ended: by a crash of its own, with a code, or by a signal.
fn how(ended: &Ended) -> String {
    if let Some(crash) = crash(ended.exit, ended.signal) {
        return format!("the command crashed: it ended with {crash}");
    }
    match (ended.exit, ended.signal) {
        (Some(code), _) => format!("the command exited {code}"),
        (None, Some(signal)) => format!("the command was killed by {}", signal_name(signal)),
        (None, None) => "the command was killed by a signal".to_owned(),
    }
}
