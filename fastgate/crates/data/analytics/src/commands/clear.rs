//! The clean-up of the history: every command, the sums of its days and the disks' days, but for the
//! newest days that have commands.

use super::disk::day_of;
use super::records;
use crate::timings::read_error;
use crate::{Reader, Store};
use rusqlite::{Connection, Transaction, params};
use std::collections::BTreeMap;
use std::time::Instant;

/// The days that go when the newest `?2` up to the day `?1` stay, and as many after it.
///
/// The days are counted, never measured from a date, because a computer's clock can be wrong. A day
/// after today was written while the clock was ahead, or the clock is behind now and the day is a
/// true one. The two sides are counted apart, so neither takes room from the other, and a computer
/// that was off for months still has what it had.
const OLD: &str = "SELECT day FROM command_day WHERE day NOT IN (
       SELECT day FROM (SELECT day FROM command_day WHERE day <= ?1 ORDER BY day DESC LIMIT ?2)
       UNION ALL
       SELECT day FROM (SELECT day FROM command_day WHERE day > ?1 ORDER BY day DESC LIMIT ?2))
     ORDER BY day";

/// Whether a command, by the start that the column names, belongs to the day `?1`.
const ON_DAY: &str = "started_ms >= 1000 * unixepoch(?1, 'utc')
     AND started_ms < 1000 * unixepoch(?1, '+1 day', 'utc')";

/// What a [`clear`] did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Cleared {
    /// How many days it dropped.
    pub days: usize,
    /// Whether the time was over before all were dropped that have to go.
    pub unfinished: bool,
}

/// Drops all but the newest `days` days that have commands, the oldest first, as far as it comes
/// until then. A day goes in one step, so one that a stop
/// leaves is whole. The newest runs of each target stay, however old they are.
pub fn clear(
    store: &mut Store,
    days: u32,
    now_ms: i64,
    until: Instant,
) -> fastgate_diag::Result<Cleared> {
    let known = store.known();
    let mut cleared = Cleared::default();
    while let Some(left) = store.batch(|tx| clear_one(tx, (days, now_ms), known))? {
        cleared.days += 1;
        cleared.unfinished = left > 0;
        if left == 0 || Instant::now() >= until {
            break;
        }
    }
    Ok(cleared)
}

/// How many commands of each project a [`clear`] to its end drops.
pub fn would_clear(
    reader: &Reader,
    days: u32,
    now_ms: i64,
) -> fastgate_diag::Result<BTreeMap<String, u64>> {
    let of_day =
        format!("SELECT project, count(*) FROM command_run WHERE {ON_DAY} GROUP BY project");
    let read = |conn: &Connection| -> rusqlite::Result<_> {
        let mut found = BTreeMap::new();
        let mut of_day = conn.prepare(&of_day)?;
        for day in old_days(conn, days, now_ms)? {
            let mut rows = of_day.query([day])?;
            while let Some(row) = rows.next()? {
                *found.entry(row.get(0)?).or_default() += row.get::<_, u64>(1)?;
            }
        }
        Ok(found)
    };
    reader.in_one_snapshot(|reader| read(reader.connection()).map_err(read_error))
}

/// The days that go, the oldest first.
fn old_days(conn: &Connection, days: u32, now_ms: i64) -> rusqlite::Result<Vec<String>> {
    let today = day_of(conn, now_ms)?;
    conn.prepare(OLD)?
        .query_map(params![today, days], |row| row.get(0))?
        .collect()
}

/// Drops the oldest day that has to go, and gives how many are left. `None` when there was none.
fn clear_one(
    tx: &Transaction<'_>,
    (days, now_ms): (u32, i64),
    known: u32,
) -> rusqlite::Result<Option<usize>> {
    let old = old_days(tx, days, now_ms)?;
    let Some(day) = old.first() else {
        return Ok(None);
    };
    for table in ["day_total", "disk_day", "command_day"] {
        tx.execute(&format!("DELETE FROM {table} WHERE day = ?1"), [day])?;
    }
    tx.execute(&format!("DELETE FROM command_run WHERE {ON_DAY}"), [day])?;
    if old.len() == 1 {
        drop_what_nothing_names(tx, known)?;
    }
    Ok(Some(old.len() - 1))
}

fn drop_what_nothing_names(tx: &Transaction<'_>, known: u32) -> rusqlite::Result<()> {
    // A command kept under another time zone can lie just before the day it was counted in, and so
    // can the reading of a disk.
    tx.execute(
        "DELETE FROM command_run WHERE started_ms <
           (SELECT 1000 * unixepoch(min(day), '-1 day', 'utc') FROM command_day)",
        [],
    )?;
    tx.execute(
        "DELETE FROM disk_day WHERE day < (SELECT date(min(day), '-1 day') FROM command_day)",
        [],
    )?;
    tx.execute(
        "DELETE FROM failure_cause WHERE NOT EXISTS (
           SELECT 1 FROM command_failure f
           WHERE f.cause_key = failure_cause.cause_key AND f.project = failure_cause.project)",
        [],
    )?;
    records::prune_cases(tx, known)
}
