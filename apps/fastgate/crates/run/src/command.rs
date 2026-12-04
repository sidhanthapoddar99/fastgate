//! The `command` runner: any program, judged by its exit status. Without a report the whole command
//! is one case, named after the target. With a report, each test in it is a case, and the exit
//! status is judged beside them, never as a case of its own.

pub mod gradle;
pub mod per_file;

use crate::case::output::Output;
use crate::case::{CaseId, CaseResult, Reported};
use crate::contract::{
    Capabilities, DatabaseMode, Executed, Filter, Grain, Listing, Report, ResultSink, RunCtx,
    RunEnd, Runner, ToolObservation,
};
use crate::folder::Producer;
use crate::junit;
use crate::process::{Ended, Launcher};
use fastgate_config::RunKind;
use fastgate_diag::{Diagnostic, codes::run as code};

/// The variable that tells a command where to write its JUnit report.
pub const JUNIT_ENV: &str = "FASTGATE_JUNIT";
/// The argument text a command's report path replaces.
pub const JUNIT_PLACEHOLDER: &str = "{junit}";
/// The report's name in the target's folder.
const REPORT: &str = "junit.xml";

/// The command runner for one target.
pub struct CommandRunner<'a> {
    pub argv: &'a [String],
    /// The command writes a JUnit report to the path fastgate gives it.
    pub junit: bool,
}

impl<'a> CommandRunner<'a> {
    pub fn of(kind: &'a RunKind) -> Option<Self> {
        match kind {
            RunKind::Command { argv, junit, .. } => Some(Self {
                argv,
                junit: *junit,
            }),
            _ => None,
        }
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
            per_case_timeout: false,
            database: DatabaseMode::None,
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
                    "target `{}`: {} `{}` does not match it, and a command target runs whole",
                    ctx.target,
                    f.flag(),
                    f.text()
                ),
            ));
            if let Listing::Unknown(d) = miss.inventory {
                miss.inventory = Listing::Missed(d);
            }
            return miss;
        }
        let ended = match self.run(ctx, sink) {
            Ok(end) => end,
            Err(d) => return Executed::stopped(*d),
        };
        Executed {
            // With a report, the cases come from the report alone.
            inventory: Listing::Cases(if self.junit {
                Vec::new()
            } else {
                vec![Self::whole(ctx.target)]
            }),
            end: Some(ended),
            faults: Vec::new(),
            tool: ToolObservation::NotApplicable,
            prior_attempts: Vec::new(),
            rust_cases: None,
            warnings: Vec::new(),
        }
    }
}

impl CommandRunner<'_> {
    /// Runs the command; an error only when it could not be started.
    fn run(&self, ctx: &RunCtx<'_>, sink: &mut dyn ResultSink) -> fastgate_diag::Result<RunEnd> {
        let argv = gradle::cold(self.argv);
        if !self.junit {
            return run_whole(ctx, &argv, sink);
        }
        // A fresh path in the target's own folder: no other run reads or writes it, and fastgate
        // never removes a file it did not name.
        let producer = Producer::create(ctx.scratch, ctx.launcher)?;
        let traced_report = producer.trace_report(ctx.scratch, REPORT);
        let path = producer.folder.path().join(REPORT);
        let shown = path.to_string_lossy().into_owned();
        let argv: Vec<String> = argv
            .iter()
            .map(|a| a.replace(JUNIT_PLACEHOLDER, &shown))
            .collect();
        let env = [(JUNIT_ENV.to_owned(), shown.clone())];
        let ended = ctx
            .launcher
            .run(&argv, &env, ctx.target_cap(), &mut |_| true)?;
        let report = read_report(
            &producer,
            ctx.folder,
            ctx.launcher,
            &shown,
            traced_report.as_deref(),
        );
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
    folder: &crate::folder::Folder,
    launcher: &Launcher,
    shown: &str,
    traced_path: Option<&std::path::Path>,
) -> Report {
    let frozen = launcher.freeze();
    let retired = matches!(&frozen, Ok(crate::process::Retire::Clean));
    let kept = frozen.map_err(|d| d.cause).and_then(|_| {
        junit::read_copy(
            &producer.folder,
            REPORT,
            folder,
            "report.json",
            junit::CaseNames::NumberDuplicates,
            &|xml| launcher.redact(xml),
        )
    });
    match kept {
        Ok(Some(rows)) => {
            if retired && let Some(path) = traced_path {
                launcher.verified_report(path);
            }
            Report::Read(rows)
        }
        Ok(None) => Report::Missing,
        Err(why) => Report::Unreadable(format!("the report {shown} is not a JUnit report: {why}")),
    }
}

fn run_whole(
    ctx: &RunCtx<'_>,
    argv: &[String],
    sink: &mut dyn ResultSink,
) -> fastgate_diag::Result<RunEnd> {
    let ended = capture_whole(ctx.launcher, ctx.target, argv, ctx.case_cap())?;
    for row in ended.report.rows().unwrap_or_default() {
        sink.case(row.clone());
    }
    Ok(ended)
}

fn capture_whole(
    launcher: &Launcher,
    id: &str,
    argv: &[String],
    cap: Option<std::time::Duration>,
) -> fastgate_diag::Result<RunEnd> {
    const STREAM_LIMIT: usize = 128 * 1024;
    let mut stdout = Output::<STREAM_LIMIT>::default();
    let mut stderr = Output::<STREAM_LIMIT>::default();
    let ended = launcher.run_capturing(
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
/// result, a signal's included.
pub fn whole_end(id: &str, ended: &Ended) -> RunEnd {
    let reported = match (ended.killed, ended.exit) {
        (true, _) => Reported::TimedOut,
        (false, Some(0)) => Reported::Passed,
        _ => Reported::Failed,
    };
    let mut whole = CaseResult::new(CaseId(id.to_owned()), reported, Some(ended.wall));
    whole.whole = true;
    if reported != Reported::Passed {
        whole.message = Some(match ended.exit {
            Some(c) => format!("the command exited {c}"),
            None if ended.killed => "the command was stopped at its time cap".to_owned(),
            None => "the command was killed by a signal".to_owned(),
        });
    }
    RunEnd {
        exit: ended.exit,
        killed: ended.killed,
        report: Report::Read(vec![whole]),
        crashed: ended.exit.is_none() && !ended.killed,
        no_cases: false,
    }
}
