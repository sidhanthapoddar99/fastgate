//! Sweep idle Cargo incremental state.

use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as code};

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
                    run: "fastgate builds --help",
                    does: "Show owned build-cache operations",
                },
                Example {
                    run: "fastgate builds sweep",
                    does: "Estimate reclaimable Cargo incremental state",
                },
            ],
            related: &["doctor"],
            ..Doc::EMPTY
        },
        sweep::DOC,
    ],
    env: &[],
};

fn command() -> Command {
    Command::new("builds")
        .about("Maintain fastgate's owned build caches")
        .subcommand_required(true)
        .subcommand(sweep::command())
}

fn run(_ctx: &Ctx<'_>, args: &ArgMatches) -> Result<Outcome, Failure> {
    match args.subcommand() {
        Some(("sweep", sub)) => sweep::run(sub),
        _ => Err(Diagnostic::error(&code::MISSING_COMMAND, "builds needs a subcommand").into()),
    }
}
