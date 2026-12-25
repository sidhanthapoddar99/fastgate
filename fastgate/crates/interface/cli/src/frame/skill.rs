//! The installed agent guide, using the same catalog as --help and help --json.

use super::catalog::{self, Catalog, Flag};
use super::exits::{self, ExitCode};
use super::spec::{Failure, Outcome};
use clap::Command;
use fastgate_diag::{Diagnostic, codes::cli as code};
use serde::Serialize;
use std::fmt::Write;

pub(crate) const NAME: &str = "skill";

#[derive(Serialize)]
struct CommandLine<'a> {
    path: &'a str,
    summary: &'a str,
}

#[derive(Serialize)]
struct Step {
    purpose: &'static str,
    command: &'static str,
}

const WORKFLOW: &[Step] = &[
    Step {
        purpose: "In another folder than the code you edit, name its checkout on any command: --dir FOLDER, or --worktree BRANCH for a worktree of this repository",
        command: "fastgate run --dir FOLDER",
    },
    Step {
        purpose: "See which checks your change reaches, and why",
        command: "fastgate plan --changed main",
    },
    Step {
        purpose: "During edits, run one case by name to keep feedback quick. Replace CHECK, such as `api.unit`, and CASE with real names",
        command: "fastgate run CHECK --filter CASE --agent",
    },
    Step {
        purpose: "Read the failure, its rerun command, and its log",
        command: "fastgate last --failed",
    },
    Step {
        purpose: "Check if a run is waiting for resources",
        command: "fastgate queue",
    },
    Step {
        purpose: "Before handing over, run lint, type checks, the tests and the project's own checks on everything the branch changed. Use your actual base ref",
        command: "fastgate gate --delta main",
    },
    Step {
        purpose: "Read the latest results in this checkout",
        command: "fastgate status",
    },
    Step {
        purpose: "Look up an error code and read its next command",
        command: "fastgate explain FG1001",
    },
];

#[derive(Serialize)]
struct Guide<'a> {
    version: &'a str,
    workflow: &'static [Step],
    modes: Vec<&'a Flag>,
    exit_codes: &'a [ExitCode],
    commands: Vec<CommandLine<'a>>,
}

pub(super) fn run(root: &Command, with_command: bool) -> Result<Outcome, Failure> {
    if with_command {
        return Err(
            Diagnostic::error(&code::USAGE, "--skill takes no subcommand")
                .next("fastgate --skill")
                .into(),
        );
    }
    let catalog = catalog::catalog(root);
    let guide = guide(&catalog)?;
    Ok(Outcome::new()
        .text(text(&guide))
        .field("guide", guide)
        .next("fastgate help --json")
        .next("fastgate schema skill"))
}

fn guide(catalog: &Catalog) -> Result<Guide<'_>, Failure> {
    let run = catalog.commands.iter().find(|entry| entry.path == "run");
    let Some(run) = run else {
        return Err(missing("run"));
    };
    let modes = ["--agent", "--headless", "--json"]
        .into_iter()
        .map(|name| {
            run.flags
                .iter()
                .chain(&catalog.global_flags)
                .find(|flag| flag.long.as_deref() == Some(name))
                .ok_or_else(|| missing(name))
        })
        .collect::<Result<_, _>>()?;
    Ok(Guide {
        version: catalog.version,
        workflow: WORKFLOW,
        modes,
        exit_codes: catalog.exit_codes,
        commands: catalog
            .commands
            .iter()
            .map(|entry| CommandLine {
                path: &entry.path,
                summary: &entry.summary,
            })
            .collect(),
    })
}

fn missing(name: &str) -> Failure {
    Diagnostic::error(
        &code::INTERNAL,
        format!("agent guide entry missing from catalog: {name}"),
    )
    .into()
}

fn text(guide: &Guide<'_>) -> String {
    let mut out = format!(
        "fastgate {} agent guide\n\nEdit and hand over\n",
        guide.version
    );
    for step in guide.workflow {
        let _ = writeln!(out, "  {}\n    {}", step.purpose, step.command);
    }
    out.push_str("\nOutput modes\n");
    for flag in &guide.modes {
        let _ = writeln!(
            out,
            "  {}  {}",
            flag.long.as_deref().unwrap_or_default(),
            flag.help
        );
    }
    out.push_str("\nExit codes\n");
    out.push_str(&exits::text(&exits::pairs()));
    out.push_str("\nCommands\n");
    for command in &guide.commands {
        let _ = writeln!(out, "  {}  {}", command.path, command.summary);
    }
    out.push_str("\nRead the exact flags and defaults with fastgate help --json.\n");
    out
}

#[cfg(test)]
mod tests {
    /// The last step hands over through the gate on the branch's changes, because only the gate
    /// runs the lint and typecheck rungs and the project's command units beside the tests.
    #[test]
    fn the_hand_over_step_runs_the_gate_on_the_branch() {
        let hand_over = super::WORKFLOW
            .iter()
            .find(|step| step.purpose.starts_with("Before handing over"))
            .expect("a hand-over step");
        assert_eq!(hand_over.command, "fastgate gate --delta main");
        let runs = super::WORKFLOW.iter().map(|step| step.command);
        let branch_runs: Vec<_> = runs.filter(|c| c.contains("--changed main")).collect();
        assert!(
            branch_runs.iter().all(|c| !c.starts_with("fastgate run")),
            "a branch check without lint and typecheck: {branch_runs:?}"
        );
    }

    #[test]
    fn every_workflow_command_still_parses() {
        let root = crate::frame::tree::tree();
        for step in super::WORKFLOW {
            root.clone()
                .try_get_matches_from(step.command.split_whitespace())
                .unwrap();
        }
    }
}
