//! Status reads queue receipts only. Collection needs proof that the owner exited.
pub(super) mod funding;
mod grant;
pub(super) mod pools;
mod portable;
pub(crate) use grant::{Grant, Teller};
pub(super) mod recovery;

use crate::frame::spec::{Ctx, Doc, EnvVar, Example, Failure, Group, Outcome, Project, Spec};
use clap::{ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::queue::COMMAND_NOT_RUN};
use fastgate_queue::Store;
use fastgate_store::{Area, Home};

const HOME: &[EnvVar] = &[EnvVar {
    name: fastgate_base::env::HOME_ENV,
    meaning: "the fastgate home that owns these resource leases",
    default: Some(fastgate_store::DEFAULT_TEXT),
}];

pub(crate) const SPEC: Spec = Spec {
    name: "resources",
    group: Group::Setup,
    project: Project::Anywhere,
    command,
    run,
    docs: DOCS,
    env: HOME,
};

const DOCS: &[Doc] = &[
    Doc {
        path: "resources",
        examples: &[
            Example {
                run: "fastgate resources status",
                does: "Show resource allocations for this home",
            },
            Example {
                run: "fastgate resources --help",
                does: "List resource commands",
            },
        ],
        related: &["resources status"],
        env: Some(&[]),
        ..Doc::EMPTY
    },
    Doc {
        path: "resources status",
        examples: &[
            Example {
                run: "fastgate resources status",
                does: "Show outstanding external resources",
            },
            Example {
                run: "fastgate resources status --json",
                does: "Read the same report as JSON",
            },
        ],
        failing: &[Example {
            run: "FASTGATE_HOME= fastgate resources status",
            does: "Exit 2: FASTGATE_HOME is empty",
        }],
        related: &["resources gc"],
        schema: Some(include_str!(
            "../../../../../../schemas/commands/resources-status.json"
        )),
        env: Some(HOME),
        ..Doc::EMPTY
    },
    Doc {
        path: "resources gc",
        examples: &[
            Example {
                run: "fastgate resources gc",
                does: "Reclaim abandoned external resources",
            },
            Example {
                run: "fastgate resources gc --json",
                does: "Read the same report as JSON",
            },
        ],
        failing: &[Example {
            run: "FASTGATE_HOME= fastgate resources gc",
            does: "Exit 2: FASTGATE_HOME is empty",
        }],
        related: &["resources status"],
        schema: Some(include_str!(
            "../../../../../../schemas/commands/resources-gc.json"
        )),
        env: Some(HOME),
        ..Doc::EMPTY
    },
];

fn command() -> Command {
    Command::new("resources").about("External resources used by tests")
        .subcommand_required(true)
        .subcommand(Command::new("status").about("Show registered leases without starting any commands")
            .long_about("List this home's resource reservations from the queue without running any resource command. It also names each service that another fastgate home of this account left, with how to end it."))
        .subcommand(Command::new("gc").about("Reclaim resources of retired workers")
            .long_about("Run recorded cleanup only after the worker retires and the original inputs and tools are verified. A failed cleanup keeps the reservation. It covers every project and checkout that uses this fastgate home, not only this one, and names each service that another home of this account left, with how to end it. A service whose folder in the home was deleted cannot be ended: its reservation is given back, and a warning names it, because it may still run. For a deleted home, name that home in FASTGATE_HOME. Each release takes one free thread and does not wait for it: with none free the command exits 3 and that service stays, so run it again when `fastgate queue` shows a free thread."))
}

fn fault(why: impl Into<String>) -> Diagnostic {
    Diagnostic::error(&COMMAND_NOT_RUN, why.into())
}

fn run(_: &Ctx, args: &ArgMatches) -> Result<Outcome, Failure> {
    let gc = args.subcommand_name() == Some("gc");
    let mut report = recovery::Report::default();
    let place = fastgate_store::locate()?;
    let home = Home::existing(&place)?;
    if let Some(queue) = Store::existing(&Area::Queue.path(&place.path))? {
        let root = recovery::root(home.as_ref().map_or(place.path.as_path(), Home::root))?;
        report.collect(&queue, root, gc, &|| Ok(()))?;
        report.look_elsewhere(&queue, root)?;
    }
    Ok(report.outcome(gc))
}

#[cfg(test)]
mod tests {
    #[test]
    fn container_reservation_funds_each_independent_consumer_and_respects_the_grant() {
        use super::funding::Budget;
        let budget = Budget::for_copies([0, 2 << 30, 1 << 30]).unwrap();
        assert_eq!(budget.bytes, 3 << 30);
        assert!(budget.runner(3 << 30).is_err());
        assert_eq!(budget.runner(5 << 30).unwrap(), 2 << 30);
        assert!(Budget::for_copies([2, u64::MAX]).is_err());
        assert_eq!(Budget::for_copies([]).unwrap().bytes, 0);
    }
}
