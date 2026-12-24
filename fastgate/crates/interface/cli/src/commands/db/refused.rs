//! The broker's servers and sessions where the broker cannot run: each refuses before it reads or
//! starts anything.

use crate::frame::spec::{Ctx, Failure, Outcome};
use clap::ArgMatches;
use fastgate_queue::Lease;
use fastgate_run::database;
use fastgate_store::Home;
use fastgate_workspace::config::Loaded;
use std::sync::Arc;
use std::time::Instant;

/// The broker's servers and sessions do not run on this platform.
pub(super) fn served(_ctx: &Ctx, _args: &ArgMatches) -> Result<Outcome, Failure> {
    Err(fastgate_db::unavailable().into())
}

/// The project's databases where no session can open: a target with one cannot run, and keeps no
/// pass.
pub(crate) struct Databases;

impl Databases {
    pub(crate) fn new(
        _: &Loaded,
        _: &Home,
        _: Option<(&Lease, Option<&crate::frame::worker::DatabaseWork>)>,
    ) -> Self {
        Self
    }
}

impl database::Databases for Databases {
    fn state(&self, _: &str) -> Result<String, String> {
        Err(fastgate_db::unavailable().cause)
    }

    fn open(
        &self,
        _: &str,
        _: &fastgate_base::env::LaunchEnv,
        _: Instant,
    ) -> fastgate_diag::Result<Arc<dyn database::Session>> {
        Err(fastgate_db::unavailable().into())
    }
}

/// No server starts here, so none is known.
pub(crate) fn known_databases(_: &Home, _: &Loaded) -> Vec<fastgate_analytics::insights::Database> {
    Vec::new()
}

pub(super) fn shard(_: &Loaded) -> fastgate_diag::Result<u64> {
    Err(fastgate_db::unavailable().into())
}

pub(super) fn finish_workers(lease: &Lease) -> Result<(), Failure> {
    if lease.external_memory() == 0 {
        Ok(())
    } else {
        Err(fastgate_db::unavailable().into())
    }
}
