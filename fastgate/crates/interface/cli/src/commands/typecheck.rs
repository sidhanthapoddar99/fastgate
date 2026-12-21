//! Check the full input scope of typecheck units reached by Git changes.

use super::load_args::CONFIG_VARS;
use super::native_check::{self, Kind};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};

pub(crate) const SPEC: Spec = Spec {
    name: "typecheck",
    group: Group::Lint,
    project: crate::frame::spec::Project::Required,
    command,
    run,
    docs: &[Doc {
        path: "typecheck",
        examples: &[
            Example {
                run: "fastgate typecheck --json",
                does: "Typecheck the units reached by working tree changes since HEAD",
            },
            Example {
                run: "fastgate typecheck --changed main python-types --config fastgate.toml --tier fast --budget 1m --set test.fail-fast=false",
                does: "Run one unit for changes since the merge base with main",
            },
            Example {
                run: "fastgate typecheck --no-cache",
                does: "Run the units fresh, also those that their last pass would answer",
            },
        ],
        failing: &[Example {
            run: "fastgate typecheck --changed no-such-ref",
            does: "Exit 2: the base does not name a commit",
        }],
        related: &["plan", "lint", "queue"],
        exit_codes: native_check::EXITS,
        schema: Some(include_str!(
            "../../../../../schemas/commands/typecheck.json"
        )),
        env: None,
        wrapper: false,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    native_check::command(Kind::Typecheck)
        .about("Typecheck affected units under a machine lease")
        .long_about("Select units from changes since the merge base of the given ref and HEAD, including staged and working tree edits. Each selected checker runs its full unit under the machine budget. A tsc, mypy or ty unit is answered from its last pass while nothing it can read changed.")
        .arg(
            Arg::new("no-cache")
                .long("no-cache")
                .action(ArgAction::SetTrue)
                .help("Run every unit fresh, also an unchanged one, and use no answer from mypy's cache. It saves no pass"),
        )
}

fn run(ctx: &Ctx<'_>, m: &ArgMatches) -> Result<Outcome, Failure> {
    native_check::run(Kind::Typecheck, ctx, m)
}
