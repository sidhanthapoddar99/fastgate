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
use std::collections::HashMap;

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

/// Reads the kept commands' summaries as they stand at `now_ms`, in one snapshot, with the
/// commands still queued for them added as a writer would add them. `None` for a store this build
/// has not written yet, which has no summaries.
pub fn activity(reader: &Reader, now_ms: i64) -> fastgate_diag::Result<Option<Activity>> {
    if reader.schema().written < SUMMARIES_SCHEMA {
        return Ok(None);
    }
    reader.in_one_snapshot(|reader| read_all(reader.connection(), now_ms, MOST_BUCKETS).map(Some))
}

fn read_all(conn: &Connection, now_ms: i64, most: usize) -> fastgate_diag::Result<Activity> {
    let failed = |e: rusqlite::Error| {
        let cause = format!("reading the kept commands' summaries from the store failed: {e}");
        Diagnostic::error(&code::STORE_OPEN, cause).boxed()
    };
    let today = super::today(conn, now_ms).map_err(failed)?;
    let queued = crate::commands::sums::queued(conn).map_err(failed)?;
    let mut ages = Ages::new(&today.day);
    let lists = buckets::read(conn, (&today.day, &mut ages), &queued, most).map_err(failed)?;
    let starters = starters::read(conn, (&today.day, &mut ages), &queued).map_err(failed)?;
    Ok(Activity {
        today,
        oldest_ms: lists.oldest_ms,
        hours: lists.hours,
        days: lists.days,
        starters,
        left_out: lists.left_out,
    })
}

/// Days before today of the days the queued commands ended on, asked of SQLite's calendar once
/// each.
struct Ages {
    today: String,
    known: HashMap<String, Option<u32>>,
}

impl Ages {
    fn new(today: &str) -> Self {
        Self {
            today: today.to_owned(),
            known: HashMap::new(),
        }
    }

    /// How many days before today `day` is. `None` for a day after today, which a clock that was
    /// ahead wrote, and which is not read until it comes.
    fn of(&mut self, conn: &Connection, day: &str) -> rusqlite::Result<Option<u32>> {
        if let Some(age) = self.known.get(day) {
            return Ok(*age);
        }
        let age: i64 = conn.query_row(
            "SELECT CAST(julianday(?1) - julianday(?2) AS INTEGER)",
            [&self.today, day],
            |row| row.get(0),
        )?;
        let age = u32::try_from(age).ok();
        self.known.insert(day.to_owned(), age);
        Ok(age)
    }
}
