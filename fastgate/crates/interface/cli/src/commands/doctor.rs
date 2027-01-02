//! Machine checks and explicit offers to repair machine settings.

mod budget;
pub(super) use budget::{disk_advice, proposal_limit as most_for_builds};
mod disk;
mod io_accounting;
mod isolation;

use crate::frame::confirm;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::warnings;
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as code};

pub(crate) const SPEC: Spec = Spec {
    name: "doctor",
    group: Group::Setup,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[Doc {
        path: "doctor",
        examples: &[
            Example {
                run: "fastgate doctor",
                does: "Show write accounting, RAM cache use and disk space by checkout",
            },
            Example {
                run: "fastgate doctor --fix io-accounting",
                does: "Offer to delegate the io controller to this user's systemd manager",
            },
            Example {
                run: "fastgate doctor --ram-retained-mib 1536 --ram-peak-mib 4096 --ram-checkouts 2",
                does: "Check whether two measured checkout caches can fit with one active build",
            },
        ],
        failing: &[Example {
            run: "fastgate doctor --fix unknown",
            does: "Exit 2: no repair has that name",
        }],
        related: &["run"],
        schema: Some(include_str!("../../../../../schemas/commands/doctor.json")),
        ..Doc::EMPTY
    }],
    env: &[],
};

fn command() -> Command {
    Command::new("doctor")
        .about("Inspect the machine's fastgate settings")
        .arg(
            Arg::new("fix")
                .long("fix")
                .value_parser(["io-accounting"])
                .help("Offer a named repair and confirm it interactively"),
        )
        .arg(
            Arg::new("ram-retained-mib")
                .long("ram-retained-mib")
                .value_parser(clap::value_parser!(u64).range(1..))
                .requires("ram-peak-mib")
                .help("Measured cached files per checkout in MiB"),
        )
        .arg(
            Arg::new("ram-peak-mib")
                .long("ram-peak-mib")
                .value_parser(clap::value_parser!(u64).range(1..))
                .requires("ram-retained-mib")
                .help("Measured whole-run kernel memory peak in MiB"),
        )
        .arg(
            Arg::new("ram-checkouts")
                .long("ram-checkouts")
                .value_parser(clap::value_parser!(u32).range(1..))
                .help("How many cached checkouts to propose room for [default: 1]"),
        )
}

/// What this computer's config says of Rust builds in RAM, when that leaves something to advise.
pub(in crate::commands) fn ram_budget_now() -> Option<fastgate_analyze::RamBudget> {
    budget::now()
}

/// What doctor finds that a public report may carry: only fastgate's own words about write
/// accounting and the isolation backend. The disk listing stays out, because it names every
/// checkout on the machine, and so does a fix's preview, which names system files.
pub(crate) fn findings() -> String {
    let io = io_accounting::Report::inspect();
    let mut text = format!("Write accounting: {}\n", io.source);
    if let Some(reason) = &io.reason {
        text.push_str(reason);
        text.push('\n');
    }
    if io.proposal.is_some() {
        text.push_str("A repair is offered: fastgate doctor --fix io-accounting\n");
    }
    text + &isolation_block().text()
}

fn io_text(report: &io_accounting::Report) -> String {
    let mut text = format!("Write accounting: {}\n", report.source);
    if let Some(reason) = &report.reason {
        text.push_str(reason);
        text.push('\n');
    }
    if report.is_partial() {
        text.push_str(fastgate_exec::capabilities::writes::WITHOUT);
        text.push('\n');
    }
    if let Some(proposal) = &report.proposal {
        text.push_str(&io_accounting::preview(proposal));
        text.push('\n');
    }
    if report.applied {
        text.push_str("Done: the file is in place and systemd has read it.\n");
    }
    text
}

fn isolation_block() -> isolation::Block {
    isolation::Block::of(
        &fastgate_exec::isolation::host::declared(true),
        &fastgate_queue::signals::read(),
    )
}

fn run(ctx: &Ctx<'_>, args: &ArgMatches) -> Result<Outcome, Failure> {
    let budget = budget::Report::observe(args)?;
    let disk = disk::Report::observe()?;
    let mut report = io_accounting::Report::inspect();
    if args.contains_id("fix") {
        report
            .fix(
                |preview| confirm::confirm(ctx.json, preview),
                fastgate_exec::capabilities::writes::install,
            )
            .map_err(|error| Diagnostic::error(&code::DOCTOR_FIX, error.to_string()))?;
    }
    let mut text = io_text(&report);
    text.push_str(&format!(
        "Reserve  {}\n",
        budget.reserve["source"].as_str().unwrap_or_default()
    ));
    text.push_str(&budget.text());
    text.push_str(&disk.text());
    let isolation = isolation_block();
    text.push_str(&isolation.text());
    let (open, ignored) = warnings::here();
    for line in warnings::lines(&open) {
        text.push_str(&line);
        text.push('\n');
    }
    Ok(Outcome::new()
        .text(text)
        .field("io", &report)
        .field("reserve", &budget.reserve)
        .field("ram_builds", &budget)
        .field("disk", &disk)
        .field("isolation", &isolation)
        .field("warnings", &open)
        .field("warnings_ignored", ignored))
}
