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
    Capabilities, DatabaseMode, Executed, Filter, Grain, Listing, Report, ResultSink, RunCtx,
    RunEnd, Runner,
};
use crate::junit;
use crate::process::Ended;
use events::{Line, Stream};
use fast_gate_config::{Nextest, RunKind};
use fast_gate_diag::{Diagnostic, codes::run as code};
use script::Files;
use std::time::SystemTime;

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
        let files = Files::in_folder(ctx.folder);
        // The project's config is checked before anything starts, because a config that lifts
        // the hard cap would let a hung case run on.
        let project = match check::for_run(ctx.root, &self.settings.manifest, ctx.run) {
            Ok(p) => p,
            Err(d) => return Executed::stopped(*d),
        };
        if let Err(d) = fault::write(
            &files,
            &files.project_config,
            project.as_deref().unwrap_or(""),
        ) {
            return Executed::stopped(*d);
        }
        let configs = args::Configs {
            project: &files.project_config,
            tool: &files.tool_config,
        };
        let pass = Pass {
            ctx,
            files: &files,
            configs: &configs,
        };
        let executed = self.judged(&pass, filter, sink);
        // The copy of the project's config is kept masked once nothing reads it, on every path,
        // because it can hold a secret the project wrote into an environment setting.
        if let Err(d) = keep_masked(ctx, &files, &[&files.project_config]) {
            ctx.launcher.fault(*d);
        }
        executed
    }
}

impl NextestRunner<'_> {
    /// The run and every look at its outcome, once the project's config is in place.
    fn judged(
        &self,
        pass: &Pass<'_>,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        let (ctx, files) = (pass.ctx, pass.files);
        let mut warnings = Vec::new();
        let (ended, stream, since) = match self.in_order(pass, filter, sink, &mut warnings) {
            Ok(run) => run,
            Err(d) => return Executed::stopped(*d),
        };
        let mut faults = Vec::new();
        if files.version_failed(since) != Some(false) {
            faults.push(*fault::no_tool(ctx, ended.exit));
        }
        faults.extend(stream.doubts(ctx.target));
        let inventory = self.cases(pass, &ended, &stream);
        let report = report(ctx, files, since);
        // A failure the stream never showed, such as a case stopped at its cap, is known only from
        // the report, and the report can add a message or output the stream's end lacked, so
        // whatever the log does not hold yet goes to the log the failure view points at.
        for r in report.rows().unwrap_or_default() {
            if matches!(r.reported, Reported::Passed | Reported::Skipped) {
                continue;
            }
            match stream.logged(&r.id) {
                None => ctx.launcher.note(&r.log_block()),
                Some(logged) => {
                    if let Some(more) = r.details_beyond(logged) {
                        ctx.launcher.note(&more);
                    }
                }
            }
        }
        // Each exit nextest gives for a test result: its cases passed or failed, it ran no case,
        // or its build failed before any suite started. Anything else, a signal included, is no
        // test result.
        let unbuilt = ended.exit == Some(BUILD_FAILED) && !stream.started();
        let no_cases = ended.exit == Some(NO_TESTS_RUN) && !stream.started();
        let expected = matches!(ended.exit, Some(0 | TEST_RUN_FAILED)) || no_cases || unbuilt;
        Executed {
            inventory,
            end: Some(RunEnd {
                exit: ended.exit,
                killed: ended.killed,
                report,
                crashed: !ended.killed && !expected,
                no_cases: no_cases && !ended.killed,
            }),
            faults,
            tool: files.version(since),
            warnings,
        }
    }
}

/// nextest's exit when no case ran, under `--no-tests fail`.
const NO_TESTS_RUN: i32 = 4;
/// nextest's exit when its setup failed, such as a config it could not read.
const SETUP_ERROR: i32 = 96;
/// nextest's exit when a case failed and the run otherwise ended normally.
const TEST_RUN_FAILED: i32 = 100;
/// nextest's exit when the build failed; Cargo's too for a missing subcommand.
const BUILD_FAILED: i32 = 101;

/// What every step of one target's run shares.
struct Pass<'a> {
    ctx: &'a RunCtx<'a>,
    files: &'a Files<'a>,
    configs: &'a args::Configs<'a>,
}

impl NextestRunner<'_> {
    /// Runs the target with the slow-first order, and again without it when nextest refuses the
    /// config before any suite starts and the order was in it, because the order only saves time.
    fn in_order(
        &self,
        p: &Pass<'_>,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
        warnings: &mut Vec<Diagnostic>,
    ) -> fast_gate_diag::Result<(Ended, Stream, SystemTime)> {
        let (ended, stream, since) = self.streamed(p, filter, p.ctx.priorities, sink)?;
        if ended.exit != Some(SETUP_ERROR) || stream.started() || p.ctx.priorities.is_empty() {
            return Ok((ended, stream, since));
        }
        warnings.push(Diagnostic::warning(
            &code::PRIORITIES_REJECTED,
            format!(
                "target `{}`: nextest refused the config with the slow-first order; ran again without it, see {}",
                p.ctx.target,
                p.ctx.launcher.log_path().display()
            ),
        ));
        self.streamed(p, filter, &[], sink)
    }

    /// The cases the target selects: the stream's, when nextest ran to its end, else a list's. A
    /// build failure before any suite started needs no list.
    fn cases(&self, p: &Pass<'_>, ended: &Ended, stream: &Stream) -> Listing {
        let ran_out = matches!(ended.exit, Some(0 | TEST_RUN_FAILED)) && !ended.killed;
        match stream.inventory().filter(|_| ran_out) {
            Some(cases) => Listing::Cases(cases),
            None if ended.exit == Some(BUILD_FAILED) && !stream.started() && !ended.killed => {
                Listing::Unbuilt(*fault::failed(
                    p.ctx,
                    "`cargo nextest run` failed to build",
                    ended.exit,
                ))
            }
            None => self.listed(p),
        }
    }

    /// Runs the run script, each case result to the sink as it ends, and returns how it ended
    /// with the stream it printed and when it started.
    fn streamed(
        &self,
        p: &Pass<'_>,
        filter: Option<&Filter>,
        priorities: &[(CaseId, i32)],
        sink: &mut dyn ResultSink,
    ) -> fast_gate_diag::Result<(Ended, Stream, SystemTime)> {
        let (ctx, files) = (p.ctx, p.files);
        files
            .clear(&[&files.version, &files.version_status, &files.junit])
            .map_err(|why| fault::cannot(&why))?;
        let config = args::tool_config(ctx.run.budget, ctx.run.timeout, &files.junit, priorities);
        fault::write(files, &files.tool_config, &config)?;
        let run = args::run_command(self.settings, p.configs, ctx.width, filter);
        fault::write(files, &files.run_script, &script::run_script(files, &run))?;
        let env = [(args::LIBTEST_JSON_ENV.to_owned(), "1".to_owned())];
        let mut stream = Stream::default();
        let since = SystemTime::now();
        let ended = ctx.launcher.run(
            &sh(&files.run_script),
            &env,
            ctx.target_cap(),
            &mut |line| take_line(ctx, &mut stream, sink, line),
        );
        if let Err(d) = keep_masked(ctx, files, &[&files.run_script, &files.tool_config]) {
            ctx.launcher.fault(*d);
        }
        Ok((ended?, stream, since))
    }

    /// The cases the target selects, from `cargo nextest list` in a child of its own. The list
    /// is kept masked whatever the list step did, because it names every case it got to, and a
    /// case's name can hold a secret.
    fn listed(&self, p: &Pass<'_>) -> Listing {
        let listing = self.list_once(p);
        if let Err(d) = keep_masked(p.ctx, p.files, &[&p.files.list]) {
            p.ctx.launcher.fault(*d);
        }
        listing
    }

    fn list_once(&self, p: &Pass<'_>) -> Listing {
        let (ctx, files) = (p.ctx, p.files);
        let list = args::list_command(self.settings, p.configs);
        if let Err(d) = fault::write(
            files,
            &files.list_script,
            &script::list_script(files, &list),
        ) {
            return Listing::Unknown(*d);
        }
        let since = SystemTime::now();
        let ended = ctx
            .launcher
            .run(&sh(&files.list_script), &[], ctx.target_cap(), &mut |_| {
                true
            });
        if let Err(d) = keep_masked(ctx, files, &[&files.list_script]) {
            ctx.launcher.fault(*d);
        }
        let ended = match ended {
            Ok(e) => e,
            Err(d) => return Listing::Unknown(*d),
        };
        // Only a build failure is the code's fault; any other exit, such as a config nextest
        // refused or a missing toolchain, means the cases could not be listed.
        match ended.exit {
            Some(0) if !ended.killed => {}
            Some(BUILD_FAILED) if !ended.killed => {
                return Listing::Unbuilt(*fault::failed(
                    ctx,
                    "`cargo nextest list` failed to build",
                    ended.exit,
                ));
            }
            _ => return Listing::Unknown(*fault::unlisted(ctx, &ended)),
        }
        match read_list(files, since) {
            Ok(listed) => Listing::Cases(listed.selected),
            Err(e) => Listing::Unknown(*fault::no_report(ctx, &format!("the list: {e}"))),
        }
    }
}

/// One line of the run's output: a case result goes to the sink, and a case that did not pass
/// gets its whole output in the log, because the failure view shows only its first lines and
/// points there. Event lines stay out of the log, so the log is readable. Whether the line is
/// logged.
fn take_line(ctx: &RunCtx<'_>, stream: &mut Stream, sink: &mut dyn ResultSink, line: &str) -> bool {
    if !line.starts_with('{') {
        return true;
    }
    match stream.read(line) {
        Line::Case(r) => {
            if !matches!(r.reported, Reported::Passed | Reported::Skipped) {
                let block = r.log_block();
                ctx.launcher.note(&block);
                stream.log(&r.id, block);
            }
            sink.case(r);
            false
        }
        Line::Event => false,
        Line::Other => true,
    }
}

/// Rewrites files the run has used through the target's mask, once nothing reads them any more:
/// the scripts hold the filter and the tool config the case names, as the user wrote them.
fn keep_masked(
    ctx: &RunCtx<'_>,
    files: &Files<'_>,
    paths: &[&std::path::Path],
) -> fast_gate_diag::Result<()> {
    for path in paths {
        if let Some(text) = files.read(path, None).map_err(|why| fault::cannot(&why))? {
            fault::write(files, path, &ctx.launcher.redact(&text))?;
        }
    }
    Ok(())
}

fn sh(script: &std::path::Path) -> [String; 2] {
    ["sh".to_owned(), script.to_string_lossy().into_owned()]
}

/// The list the list script started at `since` wrote, read raw.
fn read_list(files: &Files<'_>, since: SystemTime) -> Result<list::Listed, String> {
    let text = files
        .read(&files.list, Some(since))?
        .ok_or_else(|| format!("{} was not written", files.list.display()))?;
    list::parse(&text)
}

/// The JUnit report the run started at `since` wrote.
fn report(ctx: &RunCtx<'_>, files: &Files<'_>, since: SystemTime) -> Report {
    let name = "junit.xml";
    match junit::read_kept(files.folder, name, since, &|xml| {
        ctx.launcher.redact_xml(xml)
    }) {
        Ok(Some(rows)) => Report::Read(rows),
        Ok(None) => Report::Missing,
        Err(e) => Report::Unreadable(format!("the JUnit report {}: {e}", files.junit.display())),
    }
}
