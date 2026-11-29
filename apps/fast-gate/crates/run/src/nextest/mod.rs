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
mod list;
mod period;
mod script;
mod workspace;

use crate::case::Reported;
use crate::contract::{
    Capabilities, DatabaseMode, Executed, Grain, Inventory, ResultSink, RunCtx, RunEnd, Runner,
};
use crate::junit;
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
        filter: Option<&crate::contract::Filter>,
        sink: &mut dyn ResultSink,
    ) -> fast_gate_diag::Result<Executed> {
        let files = Files::in_dir(ctx.dir);
        for old in [
            &files.list,
            &files.version,
            &files.version_status,
            &files.junit,
        ] {
            let _ = std::fs::remove_file(old);
        }
        // The project's config is checked before anything starts, because a config that lifts
        // the hard cap would let a hung case run on.
        let project = check::for_run(ctx.root, &self.settings.manifest, ctx.run)?;
        if project.is_none() {
            write(&files.no_config, "")?;
        }
        let configs = args::Configs {
            project: project.as_deref().unwrap_or(&files.no_config),
            tool: &files.tool_config,
        };
        let mut warnings = Vec::new();
        let (mut ended, mut stream) =
            self.streamed(ctx, &files, &configs, filter, ctx.priorities, sink)?;
        // The slow-first order only saves time: when nextest refuses the config before any suite
        // starts and the order was in it, the run goes again without it.
        if ended.exit == Some(SETUP_ERROR) && !stream.started() && !ctx.priorities.is_empty() {
            warnings.push(Diagnostic::warning(
                &code::PRIORITIES_REJECTED,
                format!(
                    "target `{}`: nextest refused the config with the slow-first order; ran again without it, see {}",
                    ctx.target,
                    ctx.launcher.log_path().display()
                ),
            ));
            (ended, stream) = self.streamed(ctx, &files, &configs, filter, &[], sink)?;
        }
        if files.version_failed() != Some(false) {
            return Err(no_tool(ctx, ended.exit));
        }
        let ran_out = matches!(ended.exit, Some(0 | TEST_RUN_FAILED)) && !ended.killed;
        let cases = match stream.inventory().filter(|_| ran_out) {
            Some(cases) => cases,
            None if ended.exit == Some(BUILD_FAILED) && !stream.started() => {
                return Err(failed(
                    ctx,
                    "`cargo nextest run` failed to build",
                    ended.exit,
                ));
            }
            None => self.listed(ctx, &files, &configs)?,
        };
        Ok(Executed {
            inventory: Inventory { cases },
            end: RunEnd {
                exit: ended.exit,
                killed: ended.killed,
                report: report(ctx, &files)?,
            },
            tool: version(&files),
            warnings,
        })
    }
}

/// nextest's exit when its setup failed, such as a config it could not read.
const SETUP_ERROR: i32 = 96;
/// nextest's exit when a case failed and the run otherwise ended normally.
const TEST_RUN_FAILED: i32 = 100;
/// nextest's exit when the build failed; Cargo's too for a missing subcommand.
const BUILD_FAILED: i32 = 101;

impl NextestRunner<'_> {
    /// Runs the run script, each case result to the sink as it ends, and returns how it ended
    /// with the stream it printed.
    fn streamed(
        &self,
        ctx: &RunCtx<'_>,
        files: &Files,
        configs: &args::Configs,
        filter: Option<&crate::contract::Filter>,
        priorities: &[(crate::case::CaseId, i32)],
        sink: &mut dyn ResultSink,
    ) -> fast_gate_diag::Result<(crate::process::Ended, Stream)> {
        for old in [&files.version, &files.version_status, &files.junit] {
            let _ = std::fs::remove_file(old);
        }
        let config = args::tool_config(ctx.run.budget, ctx.run.timeout, &files.junit, priorities);
        write(&files.tool_config, &config)?;
        let run = args::run_command(self.settings, configs, ctx.width, filter);
        write(&files.run_script, &script::run_script(files, &run))?;
        let env = [(args::LIBTEST_JSON_ENV.to_owned(), "1".to_owned())];
        let mut stream = Stream::default();
        let ended = ctx.launcher.run(
            &sh(&files.run_script),
            &env,
            ctx.target_cap(),
            &mut |line| {
                if !line.starts_with('{') {
                    return true;
                }
                match stream.read(line) {
                    Line::Case(r) => {
                        // The event line itself stays out of the log, so the log is readable;
                        // a case that did not pass gets its whole output there instead, because
                        // the failure view shows only its first lines and points here.
                        if !matches!(r.reported, Reported::Passed | Reported::Skipped) {
                            ctx.launcher.note(&format!(
                                "---- {} ({:?}) ----\n{}",
                                r.id,
                                r.reported,
                                r.output.trim_end()
                            ));
                        }
                        sink.case(r);
                        false
                    }
                    Line::Event => false,
                    Line::Other => true,
                }
            },
        )?;
        Ok((ended, stream))
    }

    /// The cases the target selects, from `cargo nextest list` in a child of its own.
    fn listed(
        &self,
        ctx: &RunCtx<'_>,
        files: &Files,
        configs: &args::Configs,
    ) -> fast_gate_diag::Result<Vec<crate::case::CaseId>> {
        let list = args::list_command(self.settings, configs);
        write(&files.list_script, &script::list_script(files, &list))?;
        let ended =
            ctx.launcher
                .run(&sh(&files.list_script), &[], ctx.target_cap(), &mut |_| {
                    true
                })?;
        // Only a build failure is the code's fault; any other exit, such as a config nextest
        // refused or a missing toolchain, means the cases could not be listed.
        match ended.exit {
            Some(0) if !ended.killed => {}
            Some(BUILD_FAILED) if !ended.killed => {
                return Err(failed(
                    ctx,
                    "`cargo nextest list` failed to build",
                    ended.exit,
                ));
            }
            _ => {
                return Err(Box::new(Diagnostic::error(
                    &code::CANNOT_START,
                    format!(
                        "target `{}`: `cargo nextest list` could not list the cases (exit {:?}{}); see {}",
                        ctx.target,
                        ended.exit,
                        if ended.killed { ", killed" } else { "" },
                        ctx.launcher.log_path().display()
                    ),
                )));
            }
        }
        let listed = read_list(files).map_err(|e| no_report(ctx, &format!("the list: {e}")))?;
        Ok(listed.selected)
    }
}

fn sh(script: &std::path::Path) -> [String; 2] {
    ["sh".to_owned(), script.to_string_lossy().into_owned()]
}

fn read_list(files: &Files) -> Result<list::Listed, String> {
    let text = std::fs::read_to_string(&files.list)
        .map_err(|e| format!("{}: {e}", files.list.display()))?;
    list::parse(&text)
}

/// The JUnit report, or `None` when the run wrote none.
fn report(
    ctx: &RunCtx<'_>,
    files: &Files,
) -> fast_gate_diag::Result<Option<Vec<crate::case::CaseResult>>> {
    junit::read_kept(&files.junit, &|xml| ctx.launcher.redact_xml(xml))
        .map_err(|e| no_report(ctx, &format!("the JUnit report: {e}")))
}

/// The first line of `cargo nextest --version`.
fn version(files: &Files) -> Option<String> {
    std::fs::read_to_string(&files.version)
        .ok()?
        .lines()
        .next()
        .map(str::to_owned)
}

/// The tool could not answer its version: it is missing, or broken.
fn no_tool(ctx: &RunCtx<'_>, exit: Option<i32>) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            &code::CANNOT_START,
            format!(
                "target `{}`: `cargo nextest --version` failed or did not run (run exit {exit:?}); see {}",
                ctx.target,
                ctx.launcher.log_path().display()
            ),
        )
        .next("mise install"),
    )
}

/// A step that failed to build or to list the cases.
fn failed(ctx: &RunCtx<'_>, what: &str, exit: Option<i32>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::TARGET_FAILED,
        format!(
            "target `{}`: {what} (exit {exit:?}); see {}",
            ctx.target,
            ctx.launcher.log_path().display()
        ),
    ))
}

fn write(path: &std::path::Path, text: &str) -> fast_gate_diag::Result<()> {
    std::fs::write(path, text).map_err(|e| write_error(path, &e))
}

fn write_error(path: &std::path::Path, e: &std::io::Error) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::CANNOT_START,
        format!("{} could not be written: {e}", path.display()),
    ))
}

fn no_report(ctx: &RunCtx<'_>, what: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::NO_REPORT,
        format!(
            "target `{}`: {what}; see {}",
            ctx.target,
            ctx.launcher.log_path().display()
        ),
    ))
}
