//! Operations on retired build artifacts owned by fast-gate.

use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{ArgMatches, Command};
use fast_gate_diag::{Diagnostic, codes::cli as code};
use fast_gate_home::Area;
use fast_gate_queue::{Store, builds::prune};
use std::fmt::Write;

mod sweep;

pub const SPEC: Spec = Spec {
    name: "builds",
    group: Group::Setup,
    command,
    run,
    docs: &[
        Doc {
            path: "builds",
            examples: &[
                Example {
                    run: "fast-gate builds --help",
                    does: "Show owned build-cache operations",
                },
                Example {
                    run: "fast-gate builds prune",
                    does: "Prune retired build artifacts",
                },
            ],
            related: &["doctor"],
            ..Doc::EMPTY
        },
        Doc {
            path: "builds prune",
            examples: &[
                Example {
                    run: "fast-gate builds prune",
                    does: "Remove verified obsolete sessions and test binaries",
                },
                Example {
                    run: "fast-gate builds prune --json",
                    does: "Report reclaimed bytes and caches that stayed pinned",
                },
            ],
            failing: &[Example {
                run: "fast-gate builds prune --unknown",
                does: "Exit 2: this option does not exist",
            }],
            related: &["doctor"],
            schema: Some(include_str!(
                "../../../../schemas/commands/builds-prune.json"
            )),
            ..Doc::EMPTY
        },
        sweep::DOC,
    ],
    env: &[],
};

fn command() -> Command {
    Command::new("builds")
        .about("Maintain fast-gate's owned build caches")
        .subcommand_required(true)
        .subcommand(Command::new("prune").about("Remove verified retired build artifacts"))
        .subcommand(sweep::command())
}

fn run(_ctx: &Ctx<'_>, args: &ArgMatches) -> Result<Outcome, Failure> {
    match args.subcommand() {
        Some(("sweep", sub)) => sweep::run(sub),
        Some(("prune", _)) => prune_retired(),
        _ => Err(Diagnostic::error(&code::MISSING_COMMAND, "builds needs a subcommand").into()),
    }
}

fn prune_retired() -> Result<Outcome, Failure> {
    let home = fast_gate_home::locate()?;
    let store = Store::existing(&Area::Queue.path(&home.path))?;
    let report = prune::run(store.as_ref())
        .map_err(|error| Diagnostic::error(&code::BUILDS_PRUNE, error.to_string()))?;
    let mut text = format!(
        "Removed {} incremental session(s) and {} old test program(s), reclaimed {}.\n",
        report.removed_sessions,
        report.removed_test_binaries,
        fast_gate_queue::bytes(report.reclaimed_bytes),
    );
    for entry in &report.kept {
        let _ = writeln!(text, "Kept {} ({})", entry.cache, entry.reason);
    }
    Ok(Outcome::new().text(text).field("pruned", &report))
}
