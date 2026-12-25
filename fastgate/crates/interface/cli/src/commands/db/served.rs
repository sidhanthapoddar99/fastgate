//! The broker's servers and sessions: `db status`, `db gc` and `db session`, which start or read
//! the shared server and its runs.

mod resolve;
mod session;
mod status;
mod target;

pub(crate) use target::Databases;

use crate::frame::spec::{Ctx, Failure, Outcome};
use clap::ArgMatches;
use fastgate_analytics::insights;
use fastgate_store::{Area, Home};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::database::DbSection;
use std::collections::BTreeMap;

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

fn maintain_borrower(
    store: &fastgate_queue::Store,
    action: fastgate_db::BorrowerAction<'_>,
) -> fastgate_diag::Result<()> {
    match action {
        fastgate_db::BorrowerAction::Prepare(run) => store.settle_retained_tree(run).map(|_| ()),
        fastgate_db::BorrowerAction::Cleaned(run) => store.acknowledge_tree(run),
    }
}

/// The server of each target with a database, where one of its image has started in this home.
pub(crate) fn known_databases(home: &Home, loaded: &Loaded) -> Vec<insights::Database> {
    let db = home.path(Area::Db);
    let databases = loaded.project.database.iter();
    let known: BTreeMap<_, _> = databases
        .filter_map(|(name, def)| {
            let image = &def.value.image.value;
            Some((name, (image, fastgate_db::server::version(&db, image)?)))
        })
        .collect();
    let runs = loaded.config.runs.iter();
    runs.filter_map(|(target, run)| {
        let (image, version) = known.get(run.database.as_ref()?)?;
        Some(insights::Database {
            target: target.clone(),
            image: (*image).clone(),
            version: version.clone(),
        })
    })
    .collect()
}

pub(super) fn shard(_: &Loaded) -> fastgate_diag::Result<u64> {
    fastgate_db::Database::shard_memory(&DbSection::default().memory)
}

/// The starter still holds the queue grant even if the worker died.
pub(super) fn finish_workers(lease: &fastgate_queue::Lease) -> Result<(), Failure> {
    let home = Home::open(&fastgate_store::locate()?)?;
    let db = home.path(Area::Db);
    if lease.external_memory() != 0 {
        fastgate_db::gc::finish_workers(&db, lease, maintain_borrower)?;
    }
    match fastgate_db::gc::finish_sessions(&db, lease, maintain_borrower) {
        failures if failures.is_empty() => Ok(()),
        failures => Err(failures.into()),
    }
}
