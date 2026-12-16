//! The kept commands added up per local hour and day, starter and project, and per starter over the
//! last days, for a view that draws them. SQLite adds every command up; the Rust side only merges
//! hours into days, bounds the lists, and folds each session in order for the starters' medians.
//!
//! A command counts under the local day and hour it ended in, as the day totals do, so the two
//! agree on what a day holds.

mod buckets;
mod clock;
mod starters;
#[cfg(test)]
mod tests;

pub use buckets::{Bucket, Sums};
pub use starters::StarterSums;

use super::Today;
use crate::Reader;
use crate::store::COMMANDS_SCHEMA;
use clock::Clock;
use fastgate_diag::{Diagnostic, codes::home as code};
use rusqlite::Connection;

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

/// Adds up the kept commands as they stand at `now_ms`, in one snapshot. `None` for a store an
/// older fastgate made and this one has not written yet, which holds no commands.
pub fn activity(reader: &Reader, now_ms: i64) -> fastgate_diag::Result<Option<Activity>> {
    let written = reader.schema().written;
    if written < COMMANDS_SCHEMA {
        return Ok(None);
    }
    let columns = Columns::of(written);
    reader.in_one_snapshot(|reader| {
        read_all(reader.connection(), &columns, now_ms, MOST_BUCKETS).map(Some)
    })
}

fn read_all(
    conn: &Connection,
    columns: &Columns,
    now_ms: i64,
    most: usize,
) -> fastgate_diag::Result<Activity> {
    let failed = |e: rusqlite::Error| {
        let cause = format!("adding up the kept commands from the store failed: {e}");
        Diagnostic::error(&code::STORE_OPEN, cause).boxed()
    };
    let clock = Clock::read(conn, now_ms)?;
    let lists = buckets::read(conn, &clock, columns, most).map_err(failed)?;
    let starters = starters::read(conn, &clock, columns).map_err(failed)?;
    Ok(Activity {
        today: clock.today,
        oldest_ms: lists.oldest_ms,
        hours: lists.hours,
        days: lists.days,
        starters,
        left_out: lists.left_out,
    })
}

/// The columns that a store no command of this build has written yet lacks, or `NULL` in their
/// place, which reads as not recorded.
struct Columns {
    /// The agent's name, or `person`, `ci`, `script`, `unknown`, the way a command's starter reads
    /// its kind and name.
    starter: &'static str,
    session: &'static str,
    args: &'static str,
    wait_kind: &'static str,
    grant_bytes: &'static str,
}

impl Columns {
    /// The columns of a store at schema `written`.
    fn of(written: u32) -> Self {
        let asked = written >= crate::store::ASKED_SCHEMA;
        let starter = written >= crate::store::STARTER_SCHEMA;
        let pick = |has: bool, column: &'static str| if has { column } else { "NULL" };
        Self {
            starter: match starter {
                true => {
                    "CASE WHEN started_by = 'agent' AND agent IS NOT NULL THEN agent
                       WHEN started_by IN ('person', 'ci', 'script') THEN started_by
                       ELSE 'unknown' END"
                }
                false => "'unknown'",
            },
            session: pick(
                starter,
                "CASE WHEN started_by = 'agent' AND agent IS NOT NULL THEN agent_session END",
            ),
            args: pick(asked, "args"),
            wait_kind: pick(asked, "wait_kind"),
            grant_bytes: pick(asked, "grant_bytes"),
        }
    }
}
