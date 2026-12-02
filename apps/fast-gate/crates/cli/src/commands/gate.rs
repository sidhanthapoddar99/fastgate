//! Run the project's ladder under one machine-wide grant.

mod capture;
mod plan;
mod report;
mod supervisor;

use super::load_args::load_args;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};
use report::Report;

pub const SPEC: Spec = Spec {
    name: "gate",
    group: Group::Lint,
    command,
    run,
    docs: &[Doc {
        path: "gate",
        examples: &[
            Example {
                run: "fast-gate gate --changed",
                does: "Check the uncommitted changes under one machine grant",
            },
            Example {
                run: "fast-gate gate --all --rerun --config fast-gate.toml --tier heavy --budget 1m",
                does: "Run all configured default and affected targets without verdict reuse",
            },
            Example {
                run: "fast-gate gate --delta HEAD~1",
                does: "Check changes from the previous commit to the working tree",
            },
        ],
        failing: &[Example {
            run: "fast-gate gate --delta no-such-ref",
            does: "Exit 3: the comparison base could not be resolved",
        }],
        related: &["lint", "typecheck", "run", "check"],
        exit_codes: &[
            (0, "the ladder passed, including its full config check"),
            (1, "a rung failed and stopped the ladder"),
            (2, "the command line is invalid"),
            (3, "one or more required checks could not run"),
            (130, "the ladder was interrupted"),
        ],
        schema: Some(include_str!("../../../../schemas/commands/gate.json")),
        ..Doc::EMPTY
    }],
    env: super::run::RUN_VARS,
};

fn command() -> Command {
    Command::new("gate")
        .about("Run lint, typecheck, test and check under one machine grant")
        .arg(toggle(
            "changed",
            "Check uncommitted changes against HEAD [default]",
        ))
        .arg(
            Arg::new("delta")
                .long("delta")
                .value_name("REF")
                .help("Check changes since the merge base of REF and HEAD"),
        )
        .arg(toggle("all", "Check every default and affected target"))
        .group(ArgGroup::new("selection").args(["changed", "delta", "all"]))
        .arg(toggle(
            "rerun",
            "Run selected typecheck and test units without verdict reuse",
        ))
        .args(load_args())
}

fn toggle(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(ArgAction::SetTrue)
        .help(help)
}

fn run(ctx: &Ctx<'_>, args: &ArgMatches) -> Result<Outcome, Failure> {
    let mode = plan::Mode::from(args);
    let mut report = Report::new(&mode);
    let result = supervisor::run(ctx, args, &mode, &mut report);
    if ctx.run_worker.is_some() {
        return match result {
            Ok(warnings) => report.worker(warnings),
            Err(fault) => report.refused(fault).worker(Vec::new()),
        };
    }
    Ok(match result {
        Ok(warnings) => report.publish(ctx.json, warnings),
        Err(fault) => report.refused(fault).publish(ctx.json, Vec::new()),
    })
}
