//! Read the latest retained run report for this worktree.

use super::load_args::{CONFIG_VARS, load_args};
use crate::frame::spec::{Ctx, Doc, Example, Exit, Failure, Group, Outcome, Spec};
use crate::runview::retained;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_store::logs::started;

pub(crate) const SPEC: Spec = Spec {
    name: "last",
    group: Group::Results,
    project: crate::frame::spec::Project::Required,
    command,
    run,
    docs: &[Doc {
        path: "last",
        examples: &[
            Example {
                run: "fastgate last",
                does: "Read the latest retained run and show its log path",
            },
            Example {
                run: "fastgate last --failed --config .fastgate/fastgate.yaml --case-limit 30s --limit 30m",
                does: "Find the latest retained run that failed a check",
            },
            Example {
                run: "fastgate last --worktree main",
                does: "Read the latest run of the worktree that has the branch main",
            },
        ],
        failing: &[Example {
            run: "fastgate last --config missing/.fastgate/fastgate.yaml",
            does: "Exit 2: the named project config does not exist",
        }],
        related: &["status", "run"],
        exit_codes: &[
            (
                0,
                "the lookup succeeded; an empty history is reported explicitly",
            ),
            (2, "a usage or config error"),
            (
                3,
                "a newer run left no report or still runs, so what is shown is older; or a retained \
                 report could not be read",
            ),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/last.json")),
        ..Doc::EMPTY
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("last")
        .about("Show the latest retained run in this worktree and its log path")
        .long_about(
            "Show the latest retained run in this worktree, with the first lines of each reported \
             failure and the log path. Lookups return 0 even when the saved run failed. \
             The stored report carries the original exit code. When a newer run was killed, ended \
             before its log opened or still runs, the first line says so and the exit is 3.",
        )
        .arg(
            Arg::new("failed")
                .long("failed")
                .action(ArgAction::SetTrue)
                .help("Find the most recent retained run that failed a check (exit 1)"),
        )
        .args(load_args())
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = crate::selection::load(m)?;
    let failed = m.get_flag("failed");
    let history = retained::History::of(&loaded)?;
    let (root, directory) = (&history.root, &history.directory);
    let (latest, text) = match history.last(failed)? {
        retained::Lookup::Current(saved) => {
            let text = saved.text();
            (Some(saved), text)
        }
        retained::Lookup::Older => (None, format!("{}\n", retained::OLDER)),
        retained::Lookup::Missing => {
            let kind = if failed { " failed" } else { "" };
            (
                None,
                format!("No retained{kind} run in {}.\n", root.display()),
            )
        }
    };
    let newer = started::newest(directory, root);
    let (text, exit) = match &newer {
        Some(newer) => (unreported(newer) + &text, Exit::CouldNotRun),
        None => (text, Exit::Passed),
    };
    Ok(Outcome::new()
        .text(text)
        .exit(exit)
        .field("newer", newer.as_ref().map(document))
        .field("worktree", root)
        .field("failed", failed)
        .field("last", latest)
        .diagnostics(loaded.warnings))
}

fn unreported(newer: &started::Started) -> String {
    let command = newer.command.as_deref().unwrap_or("run");
    let age = super::status::age(i64::try_from(newer.started_ms).unwrap_or(i64::MAX));
    let code = newer.code.as_ref().map(|code| format!(" ({code})"));
    let end = match newer.exit_code {
        Some(exit) => format!(
            "ended with exit {exit}{} and left no report",
            code.unwrap_or_default()
        ),
        None if newer.runs() => "still runs".to_owned(),
        None => "left no report, as when it is killed".to_owned(),
    };
    format!("A newer {command} started {age} and {end}. A report below is older.\n\n")
}

fn document(newer: &started::Started) -> serde_json::Value {
    serde_json::json!({
        "command": newer.command,
        "started_ms": newer.started_ms,
        "running": newer.runs(),
        "exit_code": newer.exit_code,
        "code": newer.code,
    })
}
