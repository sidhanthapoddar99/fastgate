//! The nextest runner: Rust tests, every case of every test program in one pool.
//!
//! One script per target runs `cargo nextest run`, which builds and runs, with the tool's version
//! asked beside it, as one child of the target's guard. Results stream as libtest JSON, for
//! progress and for the inventory; the JUnit report at this run's own path is the record that is
//! judged.
//!
//! The stream is the inventory when nextest ran to its end: exit 0, or 100 for failed cases, not
//! killed, every suite ended. Otherwise a second guarded child lists the cases, so a case the run
//! never reported is still known, and judged as not run. A build failure, exit 101 before any
//! suite started, needs no list. Spending that list only off the happy path keeps each target to
//! one Cargo call when it passes or fails normally.

pub mod args;
pub mod check;
mod events;
mod fault;
mod list;
mod period;
mod script;
mod workspace;

use crate::case::{CaseId, Reported};
use crate::contract::{
    Capabilities, DatabaseMode, Executed, Filter, Grain, Listing, PriorityRefusal, Report,
    ResultSink, RunCtx, RunEnd, Runner, ToolObservation,
};
use crate::folder::Producer;
use crate::junit;
use crate::process::{Ended, Retire};
use events::{Line, Stream};
use fast_gate_config::{Nextest, RunKind};
use fast_gate_diag::{Diagnostic, codes::run as code};
use script::Files;

pub use list::Listed as NextestList;

/// The nextest runner for one target.
pub struct NextestRunner<'a> {
    pub settings: &'a Nextest,
}

impl<'a> NextestRunner<'a> {
    /// The runner for a target whose kind is nextest.
    pub fn of(kind: &'a RunKind) -> Option<Self> {
        match kind {
            RunKind::Nextest(settings) => Some(Self { settings }),
            RunKind::Command { .. } => None,
        }
    }
}

impl Runner for NextestRunner<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::Case,
            per_case_timeout: true,
            database: DatabaseMode::Wrapper,
            filter: true,
        }
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        let project = match check::for_run(ctx.root, &self.settings.manifest, ctx.run) {
            Ok(p) => p,
            Err(d) => return Executed::stopped(*d),
        };
        let pass = Pass { ctx, project };
        self.judged(&pass, filter, sink)
    }
}

/// What the nextest attempt observed before any other producer could start.
struct Attempt {
    ended: Ended,
    stream: Stream,
    report: Report,
    tool: ToolObservation,
    refused_priority: bool,
    frozen: Result<Retire, Diagnostic>,
}

impl Attempt {
    fn priority_refused(&self, requested: bool) -> bool {
        requested
            && self.refused_priority
            && self.frozen == Ok(Retire::Clean)
            && self.ended.exit == Some(SETUP_ERROR)
            && !self.ended.killed
            && self.stream.pristine()
            && matches!(self.tool, ToolObservation::Read(_))
            && matches!(self.report, Report::Missing)
    }

    fn faults(&self, ctx: &RunCtx<'_>) -> Vec<Diagnostic> {
        let mut faults = self.stream.doubts(ctx.target);
        if let Err(d) = &self.frozen {
            faults.push(d.clone());
        }
        if let Report::Read(rows) = &self.report {
            if let Some(row) = rows.iter().find(|row| !row.earlier.is_empty()) {
                faults.push(Diagnostic::error(
                    &code::REPORT_DISAGREES,
                    format!(
                        "target `{}`: JUnit reports an earlier attempt for test `{}` with retries disabled",
                        ctx.target, row.id
                    ),
                ));
            }
            if !self.ended.killed
                && matches!(self.ended.exit, Some(0 | TEST_RUN_FAILED))
                && let Err(why) = self.stream.reconcile(rows, ctx.run.budget)
            {
                faults.push(Diagnostic::error(
                    &code::REPORT_DISAGREES,
                    format!("target `{}`: {why}", ctx.target),
                ));
            }
        }
        faults
    }

    fn run_end(self) -> RunEnd {
        let exit = self.ended.exit;
        let killed = self.ended.killed;
        let no_cases = exit == Some(NO_TESTS_RUN) && self.stream.pristine();
        let unbuilt = exit == Some(BUILD_FAILED) && self.stream.pristine();
        let expected = matches!(exit, Some(0 | TEST_RUN_FAILED)) || no_cases || unbuilt;
        RunEnd {
            exit,
            killed,
            report: self.report,
            crashed: !killed && !expected,
            no_cases: no_cases && !killed,
        }
    }
}

const NO_TESTS_RUN: i32 = 4;
const SETUP_ERROR: i32 = 96;
const TEST_RUN_FAILED: i32 = 100;
const BUILD_FAILED: i32 = 101;

struct Pass<'a> {
    ctx: &'a RunCtx<'a>,
    project: Option<String>,
}

impl NextestRunner<'_> {
    fn judged(&self, p: &Pass<'_>, filter: Option<&Filter>, sink: &mut dyn ResultSink) -> Executed {
        let first = match self.attempt(p, filter, p.ctx.priorities, "", sink) {
            Ok(a) => a,
            Err(d) => return Executed::stopped(*d),
        };
        let mut prior_attempts = Vec::new();
        let mut warnings = Vec::new();
        let last = if first.priority_refused(
            p.ctx
                .priorities
                .iter()
                .any(|(id, _)| args::priority_expr(id).is_some()),
        ) {
            prior_attempts.push(PriorityRefusal {
                tool: first.tool.clone(),
                faults: first.faults(p.ctx),
                end: first.run_end(),
            });
            warnings.push(priority_warning(p.ctx));
            match self.attempt(p, filter, &[], "retry-", sink) {
                Ok(a) => a,
                Err(d) => {
                    let mut stopped = Executed::stopped(*d);
                    stopped.warnings = warnings;
                    stopped.prior_attempts = prior_attempts;
                    return stopped;
                }
            }
        } else {
            first
        };
        let inventory = match &last.frozen {
            Ok(_) => self.cases(p, &last),
            Err(d) => Listing::Unknown(d.clone()),
        };
        let tool = last.tool.clone();
        let faults = last.faults(p.ctx);
        Executed {
            inventory,
            tool,
            end: Some(last.run_end()),
            faults,
            warnings,
            prior_attempts,
        }
    }

    fn cases(&self, p: &Pass<'_>, attempt: &Attempt) -> Listing {
        let ended = &attempt.ended;
        let ran_out = matches!(ended.exit, Some(0 | TEST_RUN_FAILED)) && !ended.killed;
        match attempt.stream.inventory().filter(|_| ran_out) {
            Some(cases) => Listing::Cases(cases),
            None if ended.exit == Some(BUILD_FAILED)
                && attempt.stream.pristine()
                && !ended.killed =>
            {
                Listing::Unbuilt(*fault::failed(
                    p.ctx,
                    "`cargo nextest run` failed to build",
                    ended.exit,
                ))
            }
            None => self.listed(p),
        }
    }

    fn attempt(
        &self,
        p: &Pass<'_>,
        filter: Option<&Filter>,
        priorities: &[(CaseId, i32)],
        prefix: &str,
        sink: &mut dyn ResultSink,
    ) -> fast_gate_diag::Result<Attempt> {
        let ctx = p.ctx;
        let producer = Producer::create(ctx.scratch, ctx.launcher)?;
        let files = Files::in_folder(&producer.folder).map_err(|why| fault::cannot(&why))?;
        let configs = prepare(p, &files, priorities, prefix)?;
        let run = args::run_command(self.settings, &configs, ctx.width, filter);
        let text = script::run_script(&files, &run);
        fault::write(&files, &files.run_script, &text)?;
        ctx.launcher.note("nextest-run.sh");
        let env = [
            (args::LIBTEST_JSON_ENV.to_owned(), "1".to_owned()),
            ("NO_COLOR".to_owned(), "1".to_owned()),
        ];
        let mut stream = Stream::default();
        let priority_count = priorities
            .iter()
            .filter(|(id, _)| args::priority_expr(id).is_some())
            .count();
        let rejected_priority = std::cell::Cell::new(false);
        let observe_refusal = |line: &str| {
            if priority_rejection(line, ctx.root, &files.tool_config, priority_count) {
                rejected_priority.set(true);
            }
        };
        let ended = ctx.launcher.run_observed(
            &sh(&files.run_script),
            &env,
            ctx.target_cap(),
            &mut |line| {
                let ordinary = take_line(ctx, &mut stream, sink, line);
                if ordinary {
                    observe_refusal(line);
                }
                ordinary
            },
            &mut |line| observe_refusal(line),
        );
        let frozen = ctx.launcher.freeze().map_err(|d| *d);
        let ended = ended?;
        let (tool, report) = match &frozen {
            Ok(_) => observe_run_files(ctx, &files, prefix, ended.exit),
            Err(d) => (
                ToolObservation::Failed(d.clone()),
                Report::Unreadable(d.cause.clone()),
            ),
        };
        log_report(ctx, &stream, &report);
        Ok(Attempt {
            ended,
            stream,
            report,
            tool,
            refused_priority: rejected_priority.get(),
            frozen,
        })
    }

    fn listed(&self, p: &Pass<'_>) -> Listing {
        match self.list_once(p) {
            Ok(listing) => listing,
            Err(d) => Listing::Unknown(*d),
        }
    }

    fn list_once(&self, p: &Pass<'_>) -> fast_gate_diag::Result<Listing> {
        let ctx = p.ctx;
        let producer = Producer::create(ctx.scratch, ctx.launcher)?;
        let files = Files::in_folder(&producer.folder).map_err(|why| fault::cannot(&why))?;
        let configs = prepare(p, &files, &[], "list-")?;
        let list = args::list_command(self.settings, &configs);
        let text = script::list_script(&files, &list);
        fault::write(&files, &files.list_script, &text)?;
        ctx.launcher.note("nextest-list.sh");
        let ended = ctx
            .launcher
            .run(&sh(&files.list_script), &[], ctx.target_cap(), &mut |_| {
                true
            });
        ctx.launcher.freeze()?;
        let listed = read_list(ctx, &files);
        let ended = ended?;
        let listing = match ended.exit {
            Some(0) if !ended.killed => match &listed {
                Ok(Some(listed)) => Listing::Cases(listed.selected.clone()),
                Ok(None) => return Err(fault::no_report(ctx, "the list produced no JSON")),
                Err(why) => return Err(fault::no_report(ctx, &format!("the list: {why}"))),
            },
            Some(BUILD_FAILED) if !ended.killed => Listing::Unbuilt(*fault::failed(
                ctx,
                "`cargo nextest list` failed to build",
                ended.exit,
            )),
            _ => Listing::Unknown(*fault::unlisted(ctx, &ended)),
        };
        if ended.exit != Some(0) {
            match listed {
                Err(why) => ctx
                    .launcher
                    .fault(*fault::no_report(ctx, &format!("the list: {why}"))),
                Ok(Some(_)) if ended.exit == Some(BUILD_FAILED) => {
                    ctx.launcher.fault(*fault::no_report(
                        ctx,
                        "the build failed but the list contained cases",
                    ));
                }
                _ => {}
            }
        }
        Ok(listing)
    }
}

fn priority_rejection(
    line: &str,
    root: &std::path::Path,
    path: &std::path::Path,
    count: usize,
) -> bool {
    let Some((_, text)) = line.split_once("for config file `") else {
        return false;
    };
    let Some((named, index)) = text.split_once(
        "` provided by tool `fast-gate`, failed to parse profile.fast-gate.overrides at index ",
    ) else {
        return false;
    };
    let index = index.trim_matches(|c: char| c == ':' || c.is_whitespace());
    workspace::normal(&root.join(named)) == path
        && index.parse::<usize>().is_ok_and(|index| index < count)
}

fn observe_run_files(
    ctx: &RunCtx<'_>,
    files: &Files<'_>,
    prefix: &str,
    exit: Option<i32>,
) -> (ToolObservation, Report) {
    let tool = match files.version() {
        Ok(version) => {
            let version = ctx.launcher.redact(&version);
            keep_fault(ctx, prefix, "version.txt", &version);
            ToolObservation::Read(version)
        }
        Err(why) => ToolObservation::Failed(*fault::no_tool(ctx, exit, &why)),
    };
    (tool, report(ctx, files, prefix))
}

fn priority_warning(ctx: &RunCtx<'_>) -> Diagnostic {
    Diagnostic::warning(
        &code::PRIORITIES_REJECTED,
        format!(
            "target `{}`: nextest refused a slow-first override; retrying without priorities, see {}",
            ctx.target,
            ctx.launcher.log_path().display()
        ),
    )
}

fn prepare<'f>(
    p: &Pass<'_>,
    files: &'f Files<'_>,
    priorities: &[(CaseId, i32)],
    prefix: &str,
) -> fast_gate_diag::Result<args::Configs<'f>> {
    let ctx = p.ctx;
    let config = args::tool_config(ctx.run.budget, ctx.run.timeout, &files.junit, priorities);
    fault::write(files, &files.tool_config, &config)?;
    keep_fault(
        ctx,
        prefix,
        "nextest-tool.toml",
        &ctx.launcher.redact(&config),
    );
    fault::write(
        files,
        &files.project_config,
        p.project.as_deref().unwrap_or(""),
    )?;
    Ok(args::Configs {
        project: &files.project_config,
        tool: &files.tool_config,
    })
}

fn keep_fault(ctx: &RunCtx<'_>, prefix: &str, name: &str, text: &str) {
    if let Err(why) = ctx
        .folder
        .replace(&format!("{prefix}{name}"), text.as_bytes())
    {
        ctx.launcher.fault(*fault::cannot(&why));
    }
}

fn log_report(ctx: &RunCtx<'_>, stream: &Stream, report: &Report) {
    let Report::Read(rows) = report else { return };
    for row in rows
        .iter()
        .filter(|r| matches!(r.reported, Reported::Failed | Reported::TimedOut))
    {
        match stream.logged(&row.id) {
            None => ctx.launcher.note(&row.log_block()),
            Some(logged) => {
                if let Some(more) = row.details_beyond(logged) {
                    ctx.launcher.note(&more);
                }
            }
        }
    }
}

/// One line of the run's output: a case result goes to the sink, and a case that did not pass
/// gets its whole output in the log, because the failure view shows only its first lines and
/// points there. Event lines stay out of the log, so the log is readable. Whether the line is
/// logged.
fn take_line(ctx: &RunCtx<'_>, stream: &mut Stream, sink: &mut dyn ResultSink, line: &str) -> bool {
    let line = line.trim_start();
    if !line.starts_with('{') {
        return true;
    }
    match stream.read(line) {
        Line::Case(r) => {
            if !matches!(r.reported, Reported::Passed | Reported::Skipped) {
                let block = r.log_block();
                ctx.launcher.note(&block);
                stream.log(&r);
            }
            sink.case(r);
            false
        }
        Line::Event => false,
        Line::Other => true,
    }
}

fn sh(script: &std::path::Path) -> [String; 2] {
    ["sh".to_owned(), script.to_string_lossy().into_owned()]
}

fn read_list(ctx: &RunCtx<'_>, files: &Files<'_>) -> Result<Option<list::Listed>, String> {
    let Some(bytes) = files.read(&files.list)? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
    if text.trim().is_empty() {
        Ok(None)
    } else {
        let list = list::parse(text)?;
        let value = |ids: &[CaseId]| {
            ids.iter()
                .map(|id| ctx.launcher.redact(&id.0))
                .collect::<Vec<_>>()
        };
        let kept =
            serde_json::json!({ "selected": value(&list.selected), "all": value(&list.all) });
        keep_fault(ctx, "", "list.json", &kept.to_string());
        Ok(Some(list))
    }
}

fn report(ctx: &RunCtx<'_>, files: &Files<'_>, prefix: &str) -> Report {
    let name = "junit.xml";
    match junit::read_copy(
        files.folder,
        name,
        ctx.folder,
        &format!("{prefix}report.json"),
        &|xml| ctx.launcher.redact(xml),
    ) {
        Ok(Some(rows)) => Report::Read(rows),
        Ok(None) => Report::Missing,
        Err(e) => Report::Unreadable(format!("the JUnit report: {e}")),
    }
}
