//! The broker's servers and sessions where the broker cannot run: each refuses before it reads or
//! starts anything.

use crate::frame::spec::{Ctx, Failure, Outcome};
use clap::ArgMatches;

/// The broker's servers and sessions do not run on this platform.
pub(super) fn served(_ctx: &Ctx, _args: &ArgMatches) -> Result<Outcome, Failure> {
    Err(fastgate_db::unavailable().into())
}
