//! The numbers of each day, with each day's distance from today: the day totals, the summaries of
//! the commands and targets of each day with the commands still queued for them, and the disks.

use super::{Ages, CommandDayRow, DiskDay, duration, unsigned};
use crate::commands::disk::{Last, last_row};
use crate::commands::sums::{Added, DayCommand};
use crate::commands::{KEEP_DAYS, Parts};
use rusqlite::{Connection, params};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// Days from a `YYYY-MM-DD` in `column` to today. A row dated after today was made with the clock
/// ahead, and one before the kept days is past every range, so neither is read.
fn age(column: &str) -> String {
    format!("CAST(julianday(?1) - julianday({column}) AS INTEGER)")
}

/// What the summaries add, and whether the store keeps them: one from before them has only what
/// was folded from every kept command.
pub(super) type Summed<'a> = (bool, &'a Added);

/// A day of a project's commands, oldest first, narrowed ones apart.
type DayOrder = (Reverse<u32>, String, bool);

/// Counts per bucket of a spread.
pub(super) type Counts = BTreeMap<i64, u64>;

/// The commands of each day and project, narrowed ones apart, oldest day first.
pub(super) fn commands(
    conn: &Connection,
    ages: &mut Ages,
    (stored, added): Summed<'_>,
) -> rusqlite::Result<Vec<CommandDayRow>> {
    let mut by: BTreeMap<DayOrder, (DayCommand, Counts)> = BTreeMap::new();
    if stored {
        let mut statement = conn.prepare_cached(&format!(
            "SELECT {}, project, narrowed, passed, failed, not_run, interrupted, waited_ns,
               ready_ns, built_ns, tested_ns, finished_ns, parts_unknown
             FROM day_command WHERE day BETWEEN date(?1, ?2) AND ?1",
            age("day")
        ))?;
        let mut rows = statement.query(params![ages.today(), back()])?;
        while let Some(row) = rows.next()? {
            let count = |at: usize| row.get::<_, i64>(at).map(unsigned);
            let time = |at: usize| duration(row, at).map(Option::unwrap_or_default);
            let day = DayCommand {
                passed: count(3)?,
                failed: count(4)?,
                not_run: count(5)?,
                interrupted: count(6)?,
                parts: [time(7)?, time(8)?, time(9)?, time(10)?, time(11)?],
                parts_unknown: count(12)?,
            };
            let key = (Reverse(row.get(0)?), row.get(1)?, row.get(2)?);
            by.entry(key).or_default().0.add(&day);
        }
        let mut statement = conn.prepare_cached(&format!(
            "SELECT {}, project, narrowed, bucket, n FROM day_whole_spread
             WHERE day BETWEEN date(?1, ?2) AND ?1",
            age("day")
        ))?;
        let mut rows = statement.query(params![ages.today(), back()])?;
        while let Some(row) = rows.next()? {
            let key = (Reverse(row.get(0)?), row.get(1)?, row.get(2)?);
            *by.entry(key).or_default().1.entry(row.get(3)?).or_default() += unsigned(row.get(4)?);
        }
    }
    for ((day, project, narrowed), d) in &added.days {
        if let Some(age) = kept_age(conn, ages, day)? {
            let key = (Reverse(age), project.clone(), *narrowed);
            by.entry(key).or_default().0.add(d);
        }
    }
    for (((day, project, narrowed), bucket), n) in &added.wholes {
        if let Some(age) = kept_age(conn, ages, day)? {
            let key = (Reverse(age), project.clone(), *narrowed);
            *by.entry(key).or_default().1.entry(*bucket).or_default() += unsigned(*n);
        }
    }
    Ok(by
        .into_iter()
        .map(|((Reverse(age), project, narrowed), (d, whole))| {
            let [waited, ready, built, tested, finished] = d.parts;
            CommandDayRow {
                age,
                project,
                narrowed,
                passed: d.passed,
                failed: d.failed,
                not_run: d.not_run,
                interrupted: d.interrupted,
                parts: Parts {
                    waited,
                    ready,
                    built,
                    tested,
                    finished,
                },
                parts_unknown: d.parts_unknown,
                whole: whole.into_iter().collect(),
            }
        })
        .collect())
}

/// `-92 days`: how far back a range reaches.
pub(super) fn back() -> String {
    format!("-{KEEP_DAYS} days")
}

/// The age of `day` when it is one of the days read: today or up to [`KEEP_DAYS`] before it.
pub(super) fn kept_age(
    conn: &Connection,
    ages: &mut Ages,
    day: &str,
) -> rusqlite::Result<Option<u32>> {
    Ok(ages.of(conn, day)?.filter(|age| *age <= KEEP_DAYS))
}

pub(super) fn disks(conn: &Connection, today: &str) -> rusqlite::Result<Vec<DiskDay>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {}, day, disk, bytes, since_ms, partial FROM disk_day
         WHERE day BETWEEN date(?1, ?2) AND ?1 ORDER BY disk, day",
        age("day")
    ))?;
    let rows = statement.query_map(params![today, format!("-{KEEP_DAYS} days")], |row| {
        Ok(DiskDay {
            age: row.get(0)?,
            day: row.get(1)?,
            disk: row.get(2)?,
            bytes: row.get::<_, i64>(3).map(unsigned)?,
            since_ms: row.get(4)?,
            partial: row.get(5)?,
        })
    })?;
    rows.collect()
}

pub(super) fn last(conn: &Connection) -> rusqlite::Result<Vec<Last>> {
    let mut statement = conn.prepare("SELECT disk, day, boot, counter, read_ms FROM disk_last")?;
    let rows = statement.query_map([], last_row)?;
    rows.collect()
}
