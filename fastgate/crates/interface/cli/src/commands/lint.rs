//! Read-only lint and format checks over the selected Git changes.

use super::load_args::CONFIG_VARS;
use super::native_check::{self, Kind};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{ArgMatches, Command};

pub(crate) const SPEC: Spec = Spec {
    name: "lint",
    group: Group::Lint,
    project: crate::frame::spec::Project::Required,
    command,
    run,
    docs: &[Doc {
        path: "lint",
        examples: &[
            Example {
                run: "fastgate lint",
                does: "Lint and check formatting for the working tree changes since HEAD",
            },
            Example {
                run: "fastgate lint --changed main api.lint --config .fastgate/fastgate.yaml --case-limit 1m --limit 30m --set checks.fail-fast=false",
                does: "Check one unit using changes since the merge base with main",
            },
            Example {
                run: "fastgate lint --no-cache",
                does: "Run the units fresh, also a Clippy or rustfmt unit that its last pass would answer",
            },
        ],
        failing: &[Example {
            run: "fastgate lint --changed no-such-ref",
            does: "Exit 2: the base does not name a commit",
        }],
        related: &["plan", "queue"],
        exit_codes: native_check::EXITS,
        schema: Some(include_str!("../../../../../schemas/commands/lint.json")),
        env: None,
        wrapper: false,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    native_check::command(Kind::Lint)
        .about("Lint changed files and check their formatting under a machine lease")
        .long_about("Run the configured lint and format units without editing files. Files are counted from the merge base of the given ref and HEAD, including staged and working tree edits. Clippy checks selected packages in full, and its last pass answers while nothing its build read changed. A rustfmt unit checked in full answers from its last pass while none of its files, configs or manifests changed. A Rust formatter config change checks the files that use that config.")
}

fn run(ctx: &Ctx<'_>, m: &ArgMatches) -> Result<Outcome, Failure> {
    native_check::run(Kind::Lint, ctx, m)
}
