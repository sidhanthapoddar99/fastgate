//! The broker's servers and sessions: `db status`, `db gc` and `db session`, which start or read
//! the shared server and its runs.

mod resolve;
mod session;
mod status;
mod target;

pub(crate) use target::Databases;

use crate::frame::spec::{Ctx, Failure, Outcome};
use clap::ArgMatches;

/// The subcommands that read or start the broker's servers and sessions.
pub(super) fn served(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    match m.subcommand() {
        Some(("status", _)) => status::status(),
        Some(("gc", sub)) => status::gc(sub.get_flag("stop")),
        Some(("session", sub)) => session::run(ctx, sub),
        _ => Err(fastgate_diag::Diagnostic::error(
            &fastgate_diag::codes::cli::MISSING_COMMAND,
            "`fastgate db` needs a subcommand",
        )
        .into()),
    }
}

pub(super) fn maintain_borrower(
    store: &fastgate_queue::Store,
    action: fastgate_db::BorrowerAction<'_>,
) -> fastgate_diag::Result<()> {
    match action {
        fastgate_db::BorrowerAction::Prepare(run) => store.settle_retained_tree(run).map(|_| ()),
        fastgate_db::BorrowerAction::Cleaned(run) => store.acknowledge_tree(run),
    }
}
