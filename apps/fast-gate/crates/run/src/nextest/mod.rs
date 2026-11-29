//! The nextest runner: Rust tests, every case of every test program in one pool.
//!
//! One script per target runs the tool's version, `cargo nextest list`, which builds and lists,
//! and `cargo nextest run`, which finds that build fresh, as one child, so a guard that wraps each
//! child starts once. Results stream as libtest JSON for progress, and the JUnit report at this
//! run's own path is the record that is judged.

pub mod args;
pub mod check;
mod events;
mod list;
mod script;

use crate::contract::{
    Capabilities, DatabaseMode, Executed, Grain, Inventory, ResultSink, RunCtx, RunEnd, Runner,
};
use crate::junit;
use events::Line;
use fast_gate_config::{Nextest, RunKind};
use fast_gate_diag::{Diagnostic, codes::run as code};
use script::{Files, Stage};
use std::collections::BTreeMap;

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
        filter: Option<&str>,
        sink: &mut dyn ResultSink,
    ) -> fast_gate_diag::Result<Executed> {
        let files = Files::in_dir(ctx.dir);
        for old in [&files.stage, &files.list, &files.version, &files.junit] {
            let _ = std::fs::remove_file(old);
        }
        let config = args::tool_config(ctx.run.budget, &files.junit, ctx.priorities);
        write(&files.tool_config, &config)?;
        let list = args::list_command(self.settings, &files.tool_config);
        let run = args::run_command(self.settings, &files.tool_config, ctx.width, filter);
        write(&files.script, &script::script(&files, &list, &run))?;
        let argv = ["sh".to_owned(), files.script.to_string_lossy().into_owned()];
        let env = [(args::LIBTEST_JSON_ENV.to_owned(), "1".to_owned())];
        // The list is whole once the run step streams, so the first event reads it.
        let mut suites: Option<BTreeMap<String, String>> = None;
        let ended = ctx.launcher.run(&argv, &env, None, &mut |line| {
            if !line.starts_with('{') {
                return true;
            }
            let names = suites
                .get_or_insert_with(|| read_list(&files).map(|l| l.suites).unwrap_or_default());
            match events::read(line, names) {
                Line::Case(r) => {
                    sink.case(r);
                    false
                }
                Line::Event => false,
                Line::Other => true,
            }
        })?;
        let stage = Stage::read(&files);
        if stage != Stage::Run {
            return Err(stopped_at(ctx, stage, ended.exit));
        }
        let listed = read_list(&files).map_err(|e| no_report(ctx, &format!("the list: {e}")))?;
        Ok(Executed {
            inventory: Inventory {
                cases: listed.selected,
            },
            end: RunEnd {
                exit: ended.exit,
                killed: ended.killed,
                report: report(ctx, &files)?,
            },
            tool: version(&files),
        })
    }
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
    match std::fs::read_to_string(&files.junit) {
        Ok(xml) => junit::parse(&xml)
            .map(Some)
            .map_err(|e| no_report(ctx, &format!("the JUnit report: {e}"))),
        Err(_) => Ok(None),
    }
}

/// The first line of `cargo nextest --version`.
fn version(files: &Files) -> Option<String> {
    std::fs::read_to_string(&files.version)
        .ok()?
        .lines()
        .next()
        .map(str::to_owned)
}

/// Why a script that never reached its run step stopped.
fn stopped_at(ctx: &RunCtx<'_>, stage: Stage, exit: Option<i32>) -> Box<Diagnostic> {
    let log = ctx.launcher.log_path().display();
    let t = ctx.target;
    Box::new(match stage {
        Stage::List => Diagnostic::error(
            &code::TARGET_FAILED,
            format!(
                "target `{t}`: `cargo nextest list` failed to build or list (exit {exit:?}); see {log}"
            ),
        ),
        Stage::Version => Diagnostic::error(
            &code::CANNOT_START,
            format!("target `{t}`: `cargo nextest --version` failed (exit {exit:?}); see {log}"),
        )
        .next("mise install"),
        Stage::None | Stage::Run => Diagnostic::error(
            &code::CANNOT_START,
            format!("target `{t}`: its steps did not start (exit {exit:?}); see {log}"),
        ),
    })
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
