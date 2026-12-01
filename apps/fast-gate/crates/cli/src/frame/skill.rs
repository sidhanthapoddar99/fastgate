//! The installed agent guide, using the same catalog as --help and help --json.

use super::catalog::{self, Catalog, Flag};
use super::exits::{self, ExitCode};
use super::spec::{Failure, Outcome};
use clap::Command;
use fast_gate_diag::{Diagnostic, codes::cli as code};
use serde::Serialize;
use std::fmt::Write;

pub const NAME: &str = "skill";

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
        purpose: "Choose a target and see why it was selected",
        command: "fast-gate plan --changed main",
    },
    Step {
        purpose: "During edits, run one case by name to keep feedback quick. Replace TARGET and CASE with real names",
        command: "fast-gate run TARGET --filter CASE --agent",
    },
    Step {
        purpose: "Read the failure, its rerun command, and its log",
        command: "fast-gate last --failed",
    },
    Step {
        purpose: "Check if a run is waiting for resources",
        command: "fast-gate queue",
    },
    Step {
        purpose: "Before handing over, check what the changes reach. Use your actual base ref",
        command: "fast-gate run --changed main --agent",
    },
    Step {
        purpose: "Read the latest results in this checkout",
        command: "fast-gate status",
    },
    Step {
        purpose: "Look up an error code and read its next command",
        command: "fast-gate explain FG1001",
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
                .next("fast-gate --skill")
                .into(),
        );
    }
    let catalog = catalog::catalog(root);
    let guide = guide(&catalog)?;
    Ok(Outcome::new()
        .text(text(&guide))
        .field("guide", guide)
        .next("fast-gate help --json")
        .next("fast-gate schema skill"))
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
        "fast-gate {} agent guide\n\nEdit and hand over\n",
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
    out.push_str("\nRead the exact flags and defaults with fast-gate help --json.\n");
    out
}

#[cfg(test)]
mod tests {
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
