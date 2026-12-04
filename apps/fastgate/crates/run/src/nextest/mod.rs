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
//!
//! A retained laboratory run has no production entry until an exact immutable build and runtime
//! grant can be consumed by the normal launcher.
//!
//! ```compile_fail
//! use fastgate_run::nextest::BuiltNextest;
//! ```

pub mod args;
mod artifacts;
pub(crate) mod capacity;
pub mod check;
mod docs;
pub(crate) use docs::is_doc;
mod events;
mod fault;
mod fork;
pub use fork::case_records::CaseRecord;
mod list;
mod period;
#[cfg(test)]
mod retained;
mod script;
mod stop;
pub(crate) mod workspace;

use crate::case::{CaseId, Reported};
use crate::contract::{
    Capabilities, DatabaseMode, Executed, Filter, Grain, Listing, PriorityRefusal, Report,
    ResultSink, RunCtx, RunEnd, Runner, ToolObservation,
};
use crate::folder::Producer;
use crate::process::{Ended, Retire};
use crate::session::{Move, Phase};
use events::{Line, Stream};
use fastgate_config::{Nextest, RunKind, project::RunIgnored};
use fastgate_diag::{Diagnostic, codes::run as code};
use script::Files;

pub use fork::native::dispatch;
pub use list::Listed as NextestList;

/// The nextest runner for one target.
pub struct NextestRunner<'a> {
    pub settings: &'a Nextest,
    schedule: Schedule<'a>,
}

/// The cases this invocation may start and when it stops admitting them.
#[derive(Clone, Copy)]
pub(crate) enum Schedule<'a> {
    Full,
    FailFast,
    Around(&'a [CaseId]),
}

impl<'a> NextestRunner<'a> {
    /// The runner for a target whose kind is nextest.
    pub fn of(kind: &'a RunKind) -> Option<Self> {
        match kind {
            RunKind::Nextest(settings) => Some(Self {
                settings,
                schedule: Schedule::Full,
            }),
            RunKind::Command { .. }
            | RunKind::PerFile(_)
            | RunKind::CargoTest(_)
            | RunKind::Go(_)
            | RunKind::Parts(_) => None,
        }
    }

    pub(crate) fn scheduled(mut self, schedule: Schedule<'a>) -> Self {
        self.schedule = schedule;
        self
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
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        let width = crate::test_width(self.settings.threads, ctx.width);
        let capacity = match capacity::Plan::from_env(ctx, width) {
            Ok(capacity) => capacity,
            Err(why) => return capacity_fault(ctx, &why),
        };
        let docs_width = match capacity.as_ref().map(|plan| plan.limits(width)) {
            Some(Ok((initial, _))) => initial,
            Some(Err(why)) => return capacity_fault(ctx, &why),
            None => width,
        };
        self.execute_plan(ctx, filter, phase, sink, capacity, docs_width)
    }
}

impl NextestRunner<'_> {
    fn execute_plan(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
        capacity: Option<capacity::Plan>,
        docs_width: u32,
    ) -> Executed {
        let automatic =
            !matches!(self.schedule, Schedule::Around(_)) && docs::enabled(self.settings, filter);
        if automatic && matches!(filter, Some(Filter::Case(_))) {
            return docs::run(self.settings, ctx, filter, phase, sink, docs_width);
        }
        let project = match check::for_run(ctx.root, &self.settings.build.manifest, ctx.run) {
            Ok(p) => p,
            Err(d) => return Executed::stopped(*d),
        };
        let pass = Pass {
            ctx,
            project,
            #[cfg(test)]
            retained: None,
        };
        let mut native = self.execute_cases(&pass, filter, phase, sink, capacity);
        if automatic && matches!(phase, Phase::Running) && docs::can_append(&native) {
            let docs = docs::run(self.settings, ctx, filter, phase, sink, docs_width);
            docs::append(ctx, &mut native, docs);
        }
        native
    }

    fn execute_cases(
        &self,
        pass: &Pass<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
        capacity: Option<capacity::Plan>,
    ) -> Executed {
        let ctx = pass.ctx;
        let adaptive = capacity.is_some();
        if !self.settings.embedded {
            // The external runner can express exact IDs for retries. An internal case cut
            // additionally requires the fresh producer proof held by the embedded runner.
            if adaptive {
                return capacity_fault(ctx, "a gate worker plan needs the bundled Rust runner");
            }
            return self.judged(pass, filter, phase, sink);
        }
        match fork::execute(self, pass, filter, phase, sink, capacity) {
            fork::Attempt::Executed(result) => *result,
            fork::Attempt::Unavailable(why) if adaptive => capacity_fault(ctx, &why),
            fork::Attempt::Unavailable(why) => {
                ctx.launcher.refuse_artifacts();
                let mut external = self.judged(pass, filter, phase, sink);
                external.warnings.push(Diagnostic::warning(
                    &code::CANNOT_START,
                    format!(
                        "target `{}`: using external nextest because {}",
                        ctx.target,
                        ctx.launcher.redact(&why)
                    ),
                ));
                external
            }
        }
    }
}

fn capacity_fault(ctx: &RunCtx<'_>, why: &str) -> Executed {
    Executed::stopped(Diagnostic::error(
        &code::CANNOT_START,
        format!("target `{}`: {}", ctx.target, ctx.launcher.redact(why)),
    ))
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

    fn faults(&self, ctx: &RunCtx<'_>, stopped: bool, check_totals: bool) -> Vec<Diagnostic> {
        let mut faults = self
            .stream
            .doubts(ctx.target, self.report.rows().unwrap_or_default());
        if let Err(d) = &self.frozen {
            faults.push(d.clone());
        }
        if let Report::Read(rows) = &self.report {
            if let Some(row) = rows.iter().find(|row| row.retried()) {
                faults.push(Diagnostic::error(
                    &code::REPORT_DISAGREES,
                    format!(
                        "target `{}`: JUnit reports an earlier attempt for test `{}` with retries disabled",
                        ctx.target, row.id
                    ),
                ));
            }
            if !self.ended.killed
                && matches!(self.ended.exit, Some(0 | TEST_RUN_FAILED | NO_TESTS_RUN))
                && let Err(why) = self
                    .stream
                    .reconcile(rows, ctx.run.budget, stopped, check_totals)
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
        let no_cases = exit == Some(NO_TESTS_RUN)
            && !self.stream.saw_case_results()
            && self
                .report
                .rows()
                .unwrap_or_default()
                .iter()
                .all(|row| row.reported == Reported::Skipped);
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
    #[cfg(test)]
    retained: Option<&'a retained::RetainedNextest<'a>>,
}

impl NextestRunner<'_> {
    fn judged(
        &self,
        p: &Pass<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        let (prefix, retry_prefix) = match self.schedule {
            Schedule::Around(_) => ("around-", "around-retry-"),
            _ => ("", "retry-"),
        };
        let first = match self.attempt(p, filter, p.ctx.priorities, prefix, phase, sink) {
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
                faults: first.faults(p.ctx, false, self.check_totals()),
                end: first.run_end(),
            });
            warnings.push(priority_warning(p.ctx));
            match self.attempt(p, filter, &[], retry_prefix, phase, sink) {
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
        let (inventory, faults) = self.inventory_and_faults(p, filter, phase, &last);
        let tool = last.tool.clone();
        let mut end = last.run_end();
        // These skips are non-ignored cases outside an ignored-only request. Cargo reports
        // them as filtered out. Keep their JUnit evidence for reconciliation above.
        if self.settings.run_ignored == RunIgnored::Only
            && let Report::Read(rows) = &mut end.report
        {
            rows.retain(|r| r.reported != Reported::Skipped);
        }
        Executed {
            inventory,
            tool,
            end: Some(end),
            faults,
            warnings,
            prior_attempts,
            rust_cases: None,
        }
    }

    fn inventory_and_faults(
        &self,
        p: &Pass<'_>,
        filter: Option<&Filter>,
        phase: &mut Phase,
        last: &Attempt,
    ) -> (Listing, Vec<Diagnostic>) {
        if matches!(phase, Phase::Stopping)
            && !last.ended.killed
            && last.ended.exit == Some(TEST_RUN_FAILED)
            && last.stream.saw_failure()
            && last.frozen.is_ok()
        {
            phase.advance(Move::Drained);
        }
        let inventory = match &last.frozen {
            Ok(_) if matches!(phase, Phase::Drained) => self.listed(p),
            Ok(_) => match self.schedule {
                Schedule::Around(cases) => Listing::Cases(cases.to_vec()),
                _ => self.cases(p, last),
            },
            Err(d) => Listing::Unknown(d.clone()),
        };
        let mut faults = last.faults(p.ctx, matches!(phase, Phase::Drained), self.check_totals());
        let inventory = if matches!(phase, Phase::Drained) {
            let (ran, mut stop) = stop::observe(p.ctx, last, inventory, filter, &mut faults);
            if docs::enabled(self.settings, filter)
                && let Some(remaining) = &mut stop.remaining
            {
                match docs::inventory(self.settings, p.ctx) {
                    Ok(cases) => remaining.extend(cases),
                    Err(why) => {
                        faults.push(*why);
                        stop.remaining = None;
                    }
                }
            }
            phase.advance(Move::Reconciled(stop));
            ran
        } else {
            inventory
        };
        (inventory, faults)
    }

    // With `only` or `all`, nextest's stream can count an ignored test both as run and
    // as ignored. The separately listed selection proves coverage in these modes.
    fn check_totals(&self) -> bool {
        self.settings.run_ignored == RunIgnored::Default
    }

    fn cases(&self, p: &Pass<'_>, attempt: &Attempt) -> Listing {
        #[cfg(test)]
        if let Some(retained) = p.retained {
            return Listing::Cases(retained.selected().to_vec());
        }
        let ended = &attempt.ended;
        let ran_out = matches!(ended.exit, Some(0 | TEST_RUN_FAILED)) && !ended.killed;
        match attempt
            .stream
            .inventory(attempt.report.rows().unwrap_or_default())
            .filter(|_| ran_out && self.check_totals())
        {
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
        phase: &mut Phase,
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<Attempt> {
        let ctx = p.ctx;
        let producer = Producer::create(ctx.scratch, ctx.launcher)?;
        let files = Files::in_folder(&producer.folder).map_err(|why| fault::cannot(&why))?;
        let configs = prepare(p, &files, priorities, prefix)?;
        let ordinary = || {
            ctx.cargo_command(args::run_command(
                self.settings,
                &configs,
                ctx.width,
                filter,
                self.schedule,
            ))
        };
        #[cfg(test)]
        let run = match p.retained {
            Some(retained) => args::run_with_inputs(
                self.settings,
                &configs,
                ctx.width,
                filter,
                self.schedule,
                retained.reuse_args()?,
            ),
            None => ordinary(),
        };
        #[cfg(not(test))]
        let run = ordinary();
        let run = artifacts::prepare(ctx, self.settings, &configs, &files)?
            .map(|inputs| {
                args::run_with_inputs(
                    self.settings,
                    &configs,
                    ctx.width,
                    filter,
                    self.schedule,
                    inputs,
                )
            })
            .unwrap_or(run);
        let text = script::run_script(&files, &run);
        fault::write(&files, &files.run_script, &text)?;
        ctx.launcher.note("nextest-run.sh");
        let mut stream = Stream::default();
        let priority_count = priorities
            .iter()
            .filter(|(id, _)| args::priority_expr(id).is_some())
            .count();
        let rejected_priority = std::cell::Cell::new(false);
        let observe_refusal = |line: &str| {
            if args::priority_rejection(line, ctx.root, &files.tool_config, priority_count) {
                rejected_priority.set(true);
            }
        };
        let ended = ctx.launcher.run_observed(
            &sh(&files.run_script),
            &crate::rust_runner_env(),
            ctx.target_cap(),
            &mut |line| {
                let ordinary = take_line(ctx, &mut stream, sink, line, |reported| {
                    if matches!(self.schedule, Schedule::FailFast)
                        && matches!(reported, Reported::Failed | Reported::TimedOut)
                        && matches!(phase, Phase::Running)
                    {
                        phase.advance(Move::Failure);
                    }
                });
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
        log_report(ctx, Some(&stream), &report);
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
        #[cfg(test)]
        if let Some(retained) = p.retained {
            return Listing::Cases(retained.selected().to_vec());
        }
        match self.list_once(p) {
            Ok(listing) => listing,
            Err(d) => Listing::Unknown(*d),
        }
    }

    pub(crate) fn inventory(&self, ctx: &RunCtx<'_>) -> Listing {
        match check::for_run(ctx.root, &self.settings.build.manifest, ctx.run) {
            Ok(project) => self.listed(&Pass {
                ctx,
                project,
                #[cfg(test)]
                retained: None,
            }),
            Err(d) => Listing::Unknown(*d),
        }
    }

    fn list_once(&self, p: &Pass<'_>) -> fastgate_diag::Result<Listing> {
        let ctx = p.ctx;
        let producer = Producer::create(ctx.scratch, ctx.launcher)?;
        let files = Files::in_folder(&producer.folder).map_err(|why| fault::cannot(&why))?;
        let configs = prepare(p, &files, &[], "list-")?;
        let list = p
            .ctx
            .cargo_command(args::list_command(self.settings, &configs));
        let text = script::list_script(&files, &list);
        fault::write(&files, &files.list_script, &text)?;
        ctx.launcher.note("nextest-list.sh");
        let ended = ctx.launcher.run(
            &sh(&files.list_script),
            &crate::rust_runner_env(),
            ctx.target_cap(),
            &mut |_| true,
        );
        ctx.launcher.freeze()?;
        let listed = list::read(ctx, &files);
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
    (tool, script::report(ctx, files, prefix))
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
) -> fastgate_diag::Result<args::Configs<'f>> {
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

fn log_report(ctx: &RunCtx<'_>, stream: Option<&Stream>, report: &Report) {
    let Report::Read(rows) = report else { return };
    for row in rows
        .iter()
        .filter(|r| matches!(r.reported, Reported::Failed | Reported::TimedOut))
    {
        match stream.and_then(|stream| stream.logged(&row.id)) {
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
fn take_line(
    ctx: &RunCtx<'_>,
    stream: &mut Stream,
    sink: &mut dyn ResultSink,
    line: &str,
    observe: impl FnOnce(Reported),
) -> bool {
    let line = line.trim_start();
    if !line.starts_with('{') {
        return true;
    }
    match stream.read(line) {
        Line::Case(r) => {
            observe(r.reported);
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
