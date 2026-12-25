//! Check the full input scope of typecheck units reached by Git changes.

use super::load_args::CONFIG_VARS;
use super::native_check::{self, Kind};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{ArgMatches, Command};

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
                does: "Check the types of what the uncommitted changes reach",
            },
            Example {
                run: "fastgate typecheck --changed main api.typecheck --config .fastgate/fastgate.yaml --case-limit 1m --limit 30m --set checks.fail-fast=false",
                does: "Run one type check, when the changes since the merge base with main reach it",
            },
            Example {
                run: "fastgate typecheck --no-cache",
                does: "Run the type checks fresh, also those that their last pass would answer",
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
        .about("Check the types of what the changes reach")
        .long_about("Run the type checks that the changes reach. The changes are those since the merge base of the given ref and HEAD, committed or not. Each check reads its whole code and waits its turn in the queue. One of tsc, mypy, ty or Clippy answers from its last pass while nothing that it can read changed.")
}

fn run(ctx: &Ctx<'_>, m: &ArgMatches) -> Result<Outcome, Failure> {
    native_check::run(Kind::Typecheck, ctx, m)
}
