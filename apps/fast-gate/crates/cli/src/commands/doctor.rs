//! Machine checks and explicit offers to repair machine settings.

mod io_accounting;

use crate::frame::confirm;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgMatches, Command};
use fast_gate_diag::{Diagnostic, codes::cli as code};

pub const SPEC: Spec = Spec {
    name: "doctor",
    group: Group::Setup,
    command,
    run,
    docs: &[Doc {
        path: "doctor",
        examples: &[
            Example {
                run: "fast-gate doctor",
                does: "Show the machine's available write-accounting source",
            },
            Example {
                run: "fast-gate doctor --fix io-accounting",
                does: "Offer to delegate the io controller to this user's systemd manager",
            },
        ],
        failing: &[Example {
            run: "fast-gate doctor --fix unknown",
            does: "Exit 2: no repair has that name",
        }],
        related: &["run"],
        schema: Some(include_str!("../../../../schemas/commands/doctor.json")),
        ..Doc::EMPTY
    }],
    env: &[],
};

fn command() -> Command {
    Command::new("doctor")
        .about("Inspect the machine's fast-gate settings")
        .arg(
            Arg::new("fix")
                .long("fix")
                .value_parser(["io-accounting"])
                .help("Offer a named repair and confirm it interactively"),
        )
}

fn run(ctx: &Ctx<'_>, args: &ArgMatches) -> Result<Outcome, Failure> {
    let mut report = io_accounting::Report::inspect();
    if args.contains_id("fix") {
        report
            .fix(
                |preview| confirm::confirm(ctx.json, preview),
                io_accounting::Proposal::install,
            )
            .map_err(|error| Diagnostic::error(&code::DOCTOR_FIX, error.to_string()))?;
    }
    let mut text = format!("Write accounting: {}\n", report.source);
    if let Some(reason) = &report.reason {
        text.push_str(reason);
        text.push('\n');
    }
    if let Some(proposal) = &report.proposal {
        text.push_str(&proposal.preview());
        text.push('\n');
    }
    if report.applied {
        text.push_str("Installed the drop-in and reloaded the system manager.\n");
    }
    Ok(Outcome::new().text(text).field("io", &report))
}
