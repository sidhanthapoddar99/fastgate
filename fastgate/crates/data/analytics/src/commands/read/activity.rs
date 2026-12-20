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

use super::Today;
use crate::Reader;
use crate::store::SUMMARIES_SCHEMA;
use fastgate_diag::{Diagnostic, codes::home as code};
use rusqlite::Connection;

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
    /// One per range in [`starters::RANGES`] and starter with commands in it.
    pub starters: Vec<StarterSums>,
    /// Buckets the bound left out, the oldest ones. 0: nothing was left out.
    pub left_out: u64,
}

/// Reads the kept commands' summaries as they stand at `now_ms`, in one snapshot. `None` while
/// the summaries are behind the kept commands: in a store this build has not written yet, or after
/// an older build kept a command, until this build keeps the next one and adds it.
pub fn activity(reader: &Reader, now_ms: i64) -> fastgate_diag::Result<Option<Activity>> {
    if reader.schema().written < SUMMARIES_SCHEMA {
        return Ok(None);
    }
    reader.in_one_snapshot(|reader| read_all(reader.connection(), now_ms, MOST_BUCKETS))
}

fn read_all(
    conn: &Connection,
    now_ms: i64,
    most: usize,
) -> fastgate_diag::Result<Option<Activity>> {
    let failed = |e: rusqlite::Error| {
        let cause = format!("reading the kept commands' summaries from the store failed: {e}");
        Diagnostic::error(&code::STORE_OPEN, cause).boxed()
    };
    let behind = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM command_unsummed)",
            [],
            |row| row.get::<_, bool>(0),
        )
        .map_err(failed)?;
    if behind {
        return Ok(None);
    }
    let today = super::today(conn, now_ms).map_err(failed)?;
    let lists = buckets::read(conn, &today.day, most).map_err(failed)?;
    let starters = starters::read(conn, &today.day).map_err(failed)?;
    Ok(Some(Activity {
        today,
        oldest_ms: lists.oldest_ms,
        hours: lists.hours,
        days: lists.days,
        starters,
        left_out: lists.left_out,
    }))
}
