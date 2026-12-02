//! Check the full input scope of typecheck units reached by Git changes.

use super::load_args::CONFIG_VARS;
use super::native_check::{self, Kind};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{ArgMatches, Command};

pub const SPEC: Spec = Spec {
    name: "typecheck",
    group: Group::Lint,
    command,
    run,
    docs: &[Doc {
        path: "typecheck",
        examples: &[
            Example {
                run: "fast-gate typecheck --use-warm-tools --json",
                does: "Typecheck the units reached by working tree changes since HEAD",
            },
            Example {
                run: "fast-gate typecheck --verify-warm-tools --json python-types",
                does: "Compare one whole mypy unit with its scoped daemon",
            },
            Example {
                run: "fast-gate typecheck --changed main python-types --config fast-gate.toml --tier fast --budget 1m",
                does: "Check one unit in full when there are changes since the merge base with main",
            },
        ],
        failing: &[Example {
            run: "fast-gate typecheck --changed no-such-ref",
            does: "Exit 2: the base does not name a commit",
        }],
        related: &["plan", "lint", "queue"],
        exit_codes: native_check::EXITS,
        schema: Some(include_str!("../../../../schemas/commands/typecheck.json")),
        env: None,
        wrapper: false,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    native_check::command(Kind::Typecheck)
        .about("Typecheck affected units under a machine lease")
        .long_about("Select units from changes since the merge base of the given ref and HEAD, including staged and working tree edits. Each selected checker runs its full unit under the machine budget.")
}

fn run(ctx: &Ctx<'_>, m: &ArgMatches) -> Result<Outcome, Failure> {
    native_check::run(Kind::Typecheck, ctx, m)
}
