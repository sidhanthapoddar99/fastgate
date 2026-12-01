//! Compare an optional warm execution with the ordinary target's authoritative result.

mod gradle;
mod identity;
pub(crate) mod mypy;
mod pytest;
mod scope;
pub(crate) mod server;

use super::machine::{self, Work};
use crate::frame::spec::{Ctx, Failure, Outcome};
use fast_gate_config::{Loaded, Run, RunKind};
use fast_gate_home::{Home, ProjectId};
use fast_gate_queue::Queue;
use fast_gate_run::guard::Guard;
use scope::Execution;
use std::fmt::Write;

pub(super) fn requested(matches: &clap::ArgMatches, guard: Guard, audit: bool) -> bool {
    !audit && matches!(guard, Guard::Required) && matches.get_flag("verify-warm-tools")
}

pub(super) fn launch(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    warnings: Vec<fast_gate_diag::Diagnostic>,
    work: Work<'_>,
    verify: bool,
) -> Result<Outcome, Failure> {
    let verification = verify.then(|| Comparison::new(&work)).flatten();
    let started = verification
        .as_ref()
        .map(|comparison| comparison.execution().identity());
    let project = work.project;
    let mut outcome = machine::launch(ctx, home, queue, warnings, work)?;
    if let Some((verification, started)) = verification.zip(started) {
        verification.report(ctx, home, queue, project, &mut outcome, started);
    }
    Ok(outcome)
}

#[derive(Clone, Copy)]
enum Tool {
    Gradle,
    Pytest,
    Dmypy,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Self::Gradle => "gradle",
            Self::Pytest => "pytest",
            Self::Dmypy => "dmypy",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        match name {
            "gradle" => Some(Self::Gradle),
            "pytest" => Some(Self::Pytest),
            "dmypy" => Some(Self::Dmypy),
            _ => None,
        }
    }

    fn label(self) -> String {
        format!("warm-{}", self.name())
    }

    fn target(argv: &[String]) -> Option<Self> {
        if gradle::eligible(argv) {
            Some(Self::Gradle)
        } else if pytest::eligible(argv) {
            Some(Self::Pytest)
        } else {
            None
        }
    }
}

struct Comparison<'a> {
    loaded: &'a Loaded,
    target: &'a str,
    run: &'a Run,
    argv: &'a [String],
    tool: Tool,
}

impl<'a> Comparison<'a> {
    pub(super) fn new(work: &Work<'a>) -> Option<Self> {
        let [target] = work.picked.targets.as_slice() else {
            return None;
        };
        let run = work.loaded.config.runs.get(target)?;
        let RunKind::Command {
            argv, junit: false, ..
        } = &run.kind
        else {
            return None;
        };
        if !run.needs.is_empty()
            || !run.wrap.is_empty()
            || work
                .loaded
                .config
                .strict_target_environments
                .contains_key(target)
        {
            return None;
        }
        Some(Self {
            loaded: work.loaded,
            target,
            run,
            argv,
            tool: Tool::target(argv)?,
        })
    }

    fn execution(&self) -> Execution<'_> {
        Execution {
            loaded: self.loaded,
            cwd: self.run.cwd.as_deref().unwrap_or(&self.loaded.root),
            env: Some(&self.run.env),
            tool: self.tool,
            argv: self.argv,
            timeout: self.run.timeout,
            width: self.run.kind.command_width().unwrap_or(2),
            native: None,
        }
    }

    pub(super) fn report(
        &self,
        ctx: &Ctx<'_>,
        home: &Home,
        queue: &Queue,
        project: &ProjectId,
        outcome: &mut Outcome,
        started: std::io::Result<String>,
    ) {
        let Some(printed) = outcome.supervised_output() else {
            return;
        };
        let mut structured = ctx
            .json
            .then(|| serde_json::from_str::<serde_json::Value>(&printed.stdout).ok())
            .flatten();
        let Some(document) = printed.run_document.as_mut().or(structured.as_mut()) else {
            return;
        };
        let row = &document["targets"][0];
        if row["name"] != self.target || printed.signal.is_some() {
            return;
        }
        let cold = match row["status"].as_str() {
            Some("passed") => true,
            Some("failed") if printed.exit == 1 => false,
            _ => return,
        };
        let cold_ms = row["wall_ms"].as_f64();
        let result = self
            .execution()
            .compare(home, queue, project, started, |warm| {
                Ok(cold == (warm.exit == 0))
            });
        document["warm_tool"] = serde_json::json!({
            "tool": self.tool.name(),
            "target": self.target,
            "cold_ms": cold_ms,
            "comparison": result,
        });
        if ctx.json {
            printed.stdout = format!("{document:#}\n");
        } else if !printed.stdout.is_empty() {
            let _ = writeln!(
                printed.stdout,
                "  warm {}: {}",
                self.tool.name(),
                result.summary()
            );
        }
    }
}
