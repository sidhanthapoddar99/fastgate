//! Status reads queue receipts only. Collection needs proof that the owner exited.
pub(super) mod funding;
mod grant;
pub(crate) use grant::Grant;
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
                does: "Show container allocations for this home",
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
                does: "Show outstanding private containers",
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
                does: "Reclaim abandoned private containers",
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
    Command::new("resources").about("Private containers used by tests")
        .subcommand_required(true)
        .subcommand(Command::new("status").about("Show registered container leases without contacting Docker")
            .long_about("List this home's private container reservations and create intents from the queue. No container is started or probed."))
        .subcommand(Command::new("gc").about("Reclaim containers of retired workers")
            .long_about("Remove only containers whose worker has exited and whose labels and exact ID match this home's queue record. Keep the charge while removal is uncertain."))
}

fn fault(why: impl Into<String>) -> Diagnostic {
    Diagnostic::error(&COMMAND_NOT_RUN, why.into())
}

fn run(_: &Ctx, args: &ArgMatches) -> Result<Outcome, Failure> {
    let gc = args.subcommand_name() == Some("gc");
    let mut report = recovery::Report::default();
    if let Some(home) = Home::existing(&fastgate_store::locate()?)?
        && let Some(queue) = Store::existing(&home.path(Area::Queue))?
    {
        report.collect(&queue, &home, gc)?;
    }
    Ok(report.outcome(gc))
}

#[cfg(test)]
mod tests {
    #[test]
    fn container_reservation_funds_each_independent_consumer_and_respects_the_grant() {
        use super::funding::Budget;
        let budget = Budget::for_counts([0, 2, 1], 1 << 30).unwrap();
        assert_eq!(budget.bytes, 3 << 30);
        assert!(budget.runner(3 << 30).is_err());
        assert_eq!(budget.runner(5 << 30).unwrap(), 2 << 30);
        assert!(Budget::for_counts([2, 1], u64::MAX).is_err());
        assert_eq!(Budget::for_counts([], u64::MAX).unwrap().bytes, 0);
    }
}
