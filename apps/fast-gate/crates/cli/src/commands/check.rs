//! `fast-gate check`: validates the config and reports every diagnostic. Exit 0 when there are
//! no errors (warnings allowed), 2 on any config error, 3 when a check could not run.

use super::load_args::{CONFIG_VARS, load_args, load_options};
use crate::frame::spec::{Ctx, Doc, Example, Exit, Failure, Group, Outcome, Spec};
use clap::{ArgMatches, Command};
use fast_gate_diag::{Diagnostic, codes};
use serde::Serialize;
use std::path::Path;

pub const SPEC: Spec = Spec {
    name: "check",
    group: Group::Lint,
    command,
    run,
    docs: &[Doc {
        path: "check",
        // Until the model's name and glob checks are wired in, every check exits 3, so the
        // examples that exit 0 are help, and the real runs are failing examples.
        examples: &[
            Example {
                run: "fast-gate check --help",
                does: "What check reads, its flags and its exit codes",
            },
            Example {
                run: "fast-gate check --config fast-gate.toml --tier heavy --budget 1m --help",
                does: "The same help; the flags name one project file and set options over it",
            },
        ],
        failing: &[
            Example {
                run: "fast-gate check",
                does: "Exit 3: the config reads cleanly, but the name and glob checks did not run",
            },
            Example {
                run: "fast-gate check --config missing.toml",
                does: "Exit 2: the named project file does not exist",
            },
        ],
        related: &["config show", "config schema"],
        exit_codes: &[
            (0, "no errors; warnings are allowed (not yet: the name and glob checks never run)"),
            (2, "a config error"),
            (3, "a check could not run, as the name and glob checks do not yet"),
        ],
        schema: Some(include_str!("../../../../schemas/commands/check.json")),
        env: None,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("check")
        .about("Check the config: every key, type, value and file it names")
        .args(load_args())
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let (options, mut diagnostics) = load_options(m)?;
    let loaded = match fast_gate_config::load(&options) {
        Ok(l) => l,
        Err(d) => {
            diagnostics.extend(d);
            return Err(Failure(diagnostics));
        }
    };
    let model = &loaded.config.model;
    let summary = Summary {
        file: &loaded.file,
        targets: model.targets.len(),
        groups: model.groups.len(),
        rules: model.rules.len(),
    };
    diagnostics.extend(loaded.warnings.iter().cloned());
    // The select crate's model validation is not on `main` yet. Until `check` calls it, the
    // name and glob checks did not run, and a check that could not run never reports a pass.
    diagnostics.push(Diagnostic::error(
        &codes::config::NOT_VALIDATED,
        "the name and glob checks did not run, so the config is not known to be valid",
    ));
    Ok(Outcome::new()
        .text(format!(
            "config read: {} targets, {} groups, {} rules, from {}\n",
            summary.targets,
            summary.groups,
            summary.rules,
            loaded.file.display()
        ))
        .field("summary", &summary)
        .diagnostics(diagnostics)
        .exit(Exit::CouldNotRun)
        .next("fast-gate config show"))
}

#[derive(Serialize)]
struct Summary<'a> {
    file: &'a Path,
    targets: usize,
    groups: usize,
    rules: usize,
}
