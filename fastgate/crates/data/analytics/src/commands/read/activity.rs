//! The kept commands added up per local hour and day, starter and project, and per starter over the
//! last days, for a view that draws them. Each command was added to its hour's summaries as it was
//! kept; this reads those, merges hours into days and bounds the lists.
//!
//! A command counts under the local day and hour it ended in, as the day totals do, so the two
//! agree on what a day holds.

mod buckets;
mod starters;
#[cfg(test)]
mod tests;

pub use buckets::{Bucket, Sums};
pub use starters::StarterSums;

use super::{Ages, Today};
use crate::Reader;
use crate::commands::sums::{self, Added, Source};
use crate::store::{COMMANDS_SCHEMA, SUMMARIES_SCHEMA};
use fastgate_diag::{Diagnostic, codes::home as code};
use rusqlite::Connection;

/// What the summaries add, and whether the store keeps them: one from before them has only what
/// was folded from every kept command.
type Summed<'a> = (bool, &'a Added);

/// Today and the days before it that have hour buckets.
const HOUR_DAYS: u32 = 7;

/// How many buckets each of `hours` and `days` holds at most. A busy machine with five starters
/// and twenty projects fills about this many day buckets in 92 days, so only a larger one loses
/// its oldest.
pub const MOST_BUCKETS: usize = 2_000;

/// The kept commands, added up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Activity {
    /// What every age counts from.
    pub today: Today,
    /// When the oldest command counted here started.
    pub oldest_ms: Option<i64>,
    /// One per local hour, starter and project with commands, for today and the 6 days before,
    /// newest first.
    pub hours: Vec<Bucket>,
    /// One per local day, starter and project with commands, for every kept day, newest first.
    pub days: Vec<Bucket>,
    /// One per range and starter with commands in it: 1, 7 and 30 days, and all that are kept.
    pub starters: Vec<StarterSums>,
    /// Buckets the bound left out, the oldest ones. 0: nothing was left out.
    pub left_out: u64,
}

/// Reads the kept commands' summaries as they stand at `now_ms`, in one snapshot, with the
/// commands still queued for them added as a writer would add them. A store from before the
/// summaries is read by folding every kept command. `None` for a store from before the kept
/// commands. `kept` is how many days the store is told to keep.
pub fn activity(
    reader: &Reader,
    now_ms: i64,
    kept: u32,
) -> fastgate_diag::Result<Option<Activity>> {
    let written = reader.schema().written;
    if written < COMMANDS_SCHEMA {
        return Ok(None);
    }
    reader.in_one_snapshot(|reader| {
        read_all(reader.connection(), (written, now_ms, kept), MOST_BUCKETS).map(Some)
    })
}

fn read_all(
    conn: &Connection,
    (written, now_ms, kept): (u32, i64, u32),
    most: usize,
) -> fastgate_diag::Result<Activity> {
    let failed = |e: rusqlite::Error| {
        let cause = format!("reading the kept commands' summaries from the store failed: {e}");
        Diagnostic::error(&code::STORE_OPEN, cause).boxed()
    };
    let today = super::today(conn, now_ms).map_err(failed)?;
    let (source, stored) = match written >= SUMMARIES_SCHEMA {
        true => (Source::Queued(written), true),
        false => (Source::Every(written), false),
    };
    let queued = sums::fold(conn, source).map_err(failed)?;
    let mut ages = Ages::new(&today.day);
    let summed = (stored, &queued);
    let (lists, counts) = buckets::read(conn, &mut ages, summed, (most, kept)).map_err(failed)?;
    let starters = starters::read(conn, &mut ages, summed, (kept, &counts)).map_err(failed)?;
    Ok(Activity {
        today,
        oldest_ms: lists.oldest_ms,
        hours: lists.hours,
        days: lists.days,
        starters,
        left_out: lists.left_out,
    })
}
