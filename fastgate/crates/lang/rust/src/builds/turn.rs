//! Cargo's builds in the table of their run, which gives one of them at a time the run's whole width.
//!
//! When the run gets wider while a build runs, so does the build, through its jobserver ([`tokens`]):
//! Cargo reads its job count only once, when it starts.

mod tokens;

use crate::jobs::{CASE_BYTES, compiler_job};
use fastgate_queue::run_table::{Line, Place, Sizes, Turns};
use fastgate_schedule::run_table::{Allowance, Table};

/// The table of the run at `place`, as [`Turns::open`] says, whose build hears of its jobs through a
/// jobserver.
pub fn open(place: Place<'_>, allowance: Allowance, slots: u32) -> Result<Turns, String> {
    Turns::open(place, (allowance, slots), &tokens::Jobserver)
}

/// The run table owns the pipe. The caller already accounts for memory,
/// so a job uses a thread and needs no second memory charge.
pub fn command(
    root: &std::path::Path,
    allowance: Allowance,
    width: u32,
    most: u32,
) -> Option<fastgate_queue::run_table::Grant> {
    use fastgate_base::fs::claimed::Claimed;
    use fastgate_schedule::run_table::Grows;
    let run = Claimed::claim(&root.join("run")).ok()?;
    let turns = Turns::local(run, Table::new(allowance, width), &tokens::Jobserver);
    let sizes = Sizes {
        job: |_, _| 0,
        beside: 0,
    };
    let mut line = turns.line(("exec", 0), sizes).growing(Grows::Surely);
    line.ready(most, 0).ok()?
}

/// A Cargo build of `member`, whose target the run started as number `place`.
pub(crate) fn in_line<'t>(turns: &'t Turns, member: &'t str, place: u32) -> Line<'t> {
    let sizes = Sizes {
        job: compiler_job,
        beside: CASE_BYTES,
    };
    turns.line((member, place), sizes)
}

/// The jobs that the first build of a run gets on `width` threads. The table prices them as it does
/// for [`in_line`], so what is known about a build on so many jobs is about this one.
pub fn first_jobs(allowance: Allowance, width: u32, alone: bool) -> u32 {
    let beside = if alone { 0 } else { CASE_BYTES };
    let table = Table::new(allowance, width);
    let each = compiler_job(table.compiler_memory(beside), 0);
    table.compiles(width, (each, beside))
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
