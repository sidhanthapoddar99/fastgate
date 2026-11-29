//! The nextest runner: Rust tests, every case of every test program in one pool.
//!
//! Prepare is `cargo nextest list`, which builds and lists in one Cargo call; the run step reuses
//! that build through its binaries metadata. Results stream as libtest JSON for progress, and the
//! JUnit report at this run's own path is the record that is judged.

pub mod args;
pub mod check;
mod events;
mod list;

use crate::case::CaseId;
use crate::contract::{
    Capabilities, CaseSelection, DatabaseMode, Grain, Inventory, ResultSink, RunCtx, RunEnd, Runner,
};
use crate::junit;
use args::Files;
use events::Line;
use fast_gate_config::{Nextest, RunKind};
use fast_gate_diag::{Diagnostic, codes::run as code};
use list::Listed;
use std::path::PathBuf;
use std::process::Command;

pub use list::Listed as NextestList;

/// The nextest runner for one target.
pub struct NextestRunner<'a> {
    pub settings: &'a Nextest,
}

/// What prepare leaves: the list and the files the run step reads.
pub struct Prepared {
    pub listed: Listed,
    binaries: PathBuf,
    cargo_metadata: PathBuf,
    tool_config: PathBuf,
    junit: PathBuf,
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
    type Prepared = Prepared;

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::Case,
            per_case_timeout: true,
            database: DatabaseMode::Wrapper,
            filter: true,
        }
    }

    fn prepare(&self, ctx: &RunCtx<'_>) -> fast_gate_diag::Result<(Prepared, Option<String>)> {
        let tool = version(ctx)?;
        let junit = ctx.dir.join("junit.xml");
        let tool_config = ctx.dir.join("nextest-tool.toml");
        let text = args::tool_config(ctx.run.budget, &junit, ctx.priorities);
        write(&tool_config, &text)?;
        let list_file = ctx.dir.join("list.json");
        let argv = args::to_file(&list_file, args::list_command(self.settings, &tool_config));
        let ended = ctx.launcher.run(&argv, &[], None, &mut |_| true)?;
        if ended.exit != Some(0) {
            return Err(Box::new(Diagnostic::error(
                &code::TARGET_FAILED,
                format!(
                    "target `{}`: `cargo nextest list` failed to build or list (exit {:?}); see {}",
                    ctx.target,
                    ended.exit,
                    ctx.launcher.log_path().display()
                ),
            )));
        }
        let out = std::fs::read_to_string(&list_file)
            .map_err(|e| no_report(ctx, &format!("the list {}: {e}", list_file.display())))?;
        let listed = list::parse(&out).map_err(|e| no_report(ctx, &format!("the list: {e}")))?;
        let binaries = ctx.dir.join("binaries.json");
        write(&binaries, &listed.binaries.to_string())?;
        let cargo_metadata = ctx.dir.join("cargo-metadata.json");
        metadata(ctx, &self.settings.manifest, &cargo_metadata)?;
        let prepared = Prepared {
            listed,
            binaries,
            cargo_metadata,
            tool_config,
            junit,
        };
        Ok((prepared, Some(tool)))
    }

    fn list(&self, _ctx: &RunCtx<'_>, p: &Prepared) -> fast_gate_diag::Result<Inventory> {
        Ok(Inventory {
            cases: p.listed.selected.clone(),
        })
    }

    fn run(
        &self,
        ctx: &RunCtx<'_>,
        p: &Prepared,
        selection: &CaseSelection,
        sink: &mut dyn ResultSink,
    ) -> fast_gate_diag::Result<RunEnd> {
        let _ = std::fs::remove_file(&p.junit);
        let files = Files {
            binaries: &p.binaries,
            cargo_metadata: &p.cargo_metadata,
            tool_config: &p.tool_config,
        };
        let only: Option<&[CaseId]> = match selection {
            CaseSelection::All => None,
            CaseSelection::Only(ids) => Some(ids),
        };
        let argv = args::run_command(self.settings, &files, ctx.width, only);
        let env = [(args::LIBTEST_JSON_ENV.to_owned(), "1".to_owned())];
        let ended = ctx
            .launcher
            .run(
                &argv,
                &env,
                None,
                &mut |line| match events::read(line, &p.listed.suites) {
                    Line::Case(r) => {
                        sink.case(r);
                        false
                    }
                    Line::Event => false,
                    Line::Other => true,
                },
            )?;
        let report = match std::fs::read_to_string(&p.junit) {
            Ok(xml) => Some(
                junit::parse(&xml)
                    .map_err(|e| no_report(ctx, &format!("the JUnit report: {e}")))?,
            ),
            Err(_) => None,
        };
        Ok(RunEnd {
            exit: ended.exit,
            killed: ended.killed,
            report,
        })
    }
}

/// `cargo nextest --version`'s first line, which also proves the tool is installed.
fn version(ctx: &RunCtx<'_>) -> fast_gate_diag::Result<String> {
    let out = Command::new("cargo")
        .args(["nextest", "--version"])
        .current_dir(ctx.root)
        .envs(&ctx.run.env)
        .output();
    match out {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout)
            .lines()
            .next()
            .unwrap_or("cargo-nextest")
            .to_owned()),
        Ok(o) => Err(Box::new(
            Diagnostic::error(
                &code::CANNOT_START,
                format!("target `{}`: `cargo nextest --version` failed", ctx.target),
            )
            .note(String::from_utf8_lossy(&o.stderr).trim().to_owned())
            .next("mise install"),
        )),
        Err(e) => Err(Box::new(Diagnostic::error(
            &code::CANNOT_START,
            format!("target `{}`: `cargo` could not be started: {e}", ctx.target),
        ))),
    }
}

/// `cargo metadata` for the run step, which reads the workspace from it rather than from Cargo.
fn metadata(ctx: &RunCtx<'_>, manifest: &str, to: &std::path::Path) -> fast_gate_diag::Result<()> {
    let out = Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--manifest-path",
            manifest,
        ])
        .current_dir(ctx.root)
        .envs(&ctx.run.env)
        .output()
        .map_err(|e| {
            Diagnostic::error(
                &code::CANNOT_START,
                format!("`cargo metadata` could not be started: {e}"),
            )
        })?;
    if !out.status.success() {
        return Err(Box::new(Diagnostic::error(
            &code::TARGET_FAILED,
            format!(
                "target `{}`: `cargo metadata` failed: {}",
                ctx.target,
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        )));
    }
    std::fs::write(to, &out.stdout).map_err(|e| write_error(to, &e))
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
