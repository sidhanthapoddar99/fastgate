//! Explain the current selection or a recorded run for a single target.

use super::load_args::{CONFIG_VARS, load_args};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::{
    runview::{self, explain},
    selection,
};
use clap::{Arg, ArgMatches, Command};
use std::fmt::Write;

pub const SPEC: Spec = Spec {
    name: "why",
    group: Group::Results,
    command,
    run,
    docs: &[Doc {
        path: "why",
        examples: &[
            Example {
                run: "fast-gate why t --config fast-gate.toml --tier heavy --budget 1m",
                does: "Explain whether the default selection runs target t",
            },
            Example {
                run: "fast-gate why t --changed HEAD",
                does: "Show the changed path and rule that reach t, when one does",
            },
            Example {
                run: "fast-gate why t --run old-run",
                does: "Explain t from retained evidence, or report that the evidence is unavailable",
            },
        ],
        failing: &[Example {
            run: "fast-gate why no-such-target",
            does: "Exit 2: no target has that name",
        }],
        related: &["run", "plan", "queue why"],
        schema: Some(include_str!("../../../../schemas/commands/why.json")),
        ..Doc::EMPTY
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("why")
        .about("Explain a target's selection, cache result, or recorded wait")
        .arg(
            Arg::new("target")
                .value_name("TARGET")
                .required(true)
                .help("Target to explain"),
        )
        .arg(
            Arg::new("changed")
                .long("changed")
                .value_name("REF")
                .help("Explain selection since this ref"),
        )
        .arg(
            Arg::new("run")
                .long("run")
                .value_name("ID")
                .conflicts_with("changed")
                .help("Read the explanation retained by this run"),
        )
        .args(load_args())
}

fn run(_ctx: &Ctx<'_>, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = selection::load(m)?;
    let name = m.get_one::<String>("target").expect("required target");
    let run = m.get_one::<String>("run");
    let source = if run.is_some() { "recorded" } else { "current" };
    let target = match run {
        Some(run) => {
            fast_gate_queue::RunId::new(run)?;
            let project = runview::project_id(&loaded)?;
            explain::recorded(&loaded.root, &project, run, name)
        }
        None => {
            runview::named(&loaded, std::slice::from_ref(name))?;
            let pick =
                runview::choose(&loaded, m.get_one::<String>("changed").map(String::as_str))?;
            explain::Selection::from_pick(&pick, name).map(|selection| explain::Target {
                selection,
                execution: None,
                cache: None,
                waits: Vec::new(),
            })
        }
    };
    let text = target.as_ref().map_or_else(
        || format!("{name}: no explanation was recorded for this target in this checkout\n"),
        |target| describe(name, target),
    );
    Ok(Outcome::new()
        .text(text)
        .field("target", name)
        .field("source", source)
        .field("run_id", run)
        .field("explanation", target)
        .diagnostics(loaded.warnings))
}

fn describe(name: &str, target: &explain::Target) -> String {
    let state = if target.selection.selected {
        "selected"
    } else {
        "left out"
    };
    let mut text = format!("{name}: {state} ({})\n", target.selection.because);
    if let Some(execution) = &target.execution {
        let _ = writeln!(
            text,
            "execution: {}",
            execution["state"]
                .as_str()
                .or_else(|| execution["status"].as_str())
                .unwrap_or("unknown")
        );
    }
    if let Some(cache) = &target.cache {
        let _ = writeln!(
            text,
            "cache: {}",
            cache["why"].as_str().unwrap_or("unknown")
        );
    }
    for wait in &target.waits {
        if let Some(detail) = wait["last"]["detail"].as_str() {
            let _ = writeln!(text, "wait: {detail}");
        }
    }
    text
}
