//! The numbers of each day, with each day's distance from today.

use super::{DayRow, DiskDay, WholeRow, duration, parts, unsigned};
use crate::commands::KEEP_DAYS;
use crate::commands::disk::{Last, last_row};
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::time::Duration;

/// The day a command ended, which is the day its totals are counted under.
const ENDED: &str = "date((started_ms + whole_ns / 1000000) / 1000, 'unixepoch', 'localtime')";

/// Days from a `YYYY-MM-DD` in `column` to today. A row dated after today was made with the clock
/// ahead, and one before the kept days is past every range, so neither is read.
fn age(column: &str) -> String {
    format!("CAST(julianday(?1) - julianday({column}) AS INTEGER)")
}

pub(super) fn wholes(conn: &Connection, today: &str) -> rusqlite::Result<Vec<WholeRow>> {
    let mut statement = conn.prepare(&format!(
        "SELECT * FROM (SELECT {} AS age, project, exit, whole_ns, waited_ns, ready_ns, built_ns, tested_ns,
           finished_ns
         FROM command_run ORDER BY started_ms) WHERE age BETWEEN 0 AND ?2",
        age(ENDED)
    ))?;
    let rows = statement.query_map(params![today, KEEP_DAYS], |row| {
        Ok(WholeRow {
            age: row.get(0)?,
            project: row.get(1)?,
            exit: row.get(2)?,
            whole: duration(row, 3)?.unwrap_or_default(),
            parts: parts(row, 4)?,
        })
    })?;
    rows.collect()
}

pub(super) fn days(conn: &Connection, today: &str) -> rusqlite::Result<Vec<DayRow>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {}, day, project, kind, target, worktree, runs, failed, reused, wall_ns,
           saved_ns, saved_unknown, write_bytes, write_unknown, cpu_ns, cpu_unknown, build_ns,
           test_ns, phases_unknown
         FROM day_total WHERE day BETWEEN date(?1, ?2) AND ?1
         ORDER BY day, project, kind, target, worktree",
        age("day")
    ))?;
    let rows = statement.query_map(params![today, format!("-{KEEP_DAYS} days")], |row| {
        let count = |at: usize| row.get::<_, i64>(at).map(unsigned);
        let time = |at: usize| duration(row, at).map(Option::unwrap_or_default);
        Ok(DayRow {
            age: row.get(0)?,
            day: row.get(1)?,
            project: row.get(2)?,
            kind: row.get(3)?,
            target: row.get(4)?,
            worktree: row.get(5)?,
            runs: count(6)?,
            failed: count(7)?,
            reused: count(8)?,
            wall: time(9)?,
            saved: time(10)?,
            saved_unknown: count(11)?,
            write_bytes: count(12)?,
            write_unknown: count(13)?,
            cpu: time(14)?,
            cpu_unknown: count(15)?,
            build: time(16)?,
            test: time(17)?,
            phases_unknown: count(18)?,
            cpu_wall: None,
            phases_wall: None,
            first_commit: None,
            full: Vec::new(),
        })
    })?;
    let mut rows: Vec<DayRow> = rows.collect::<Result<_, _>>()?;
    add_passes(conn, &mut rows)?;
    Ok(rows)
}

/// Gives each day its first commit, the times of its full passes, and the wall time of the runs
/// whose processor time is known, and of those whose phases are. A part of a target's tests is no
/// time to compare a whole run with, so a filtered run gives no full pass.
fn add_passes(conn: &Connection, rows: &mut [DayRow]) -> rusqlite::Result<()> {
    let mut at: HashMap<[String; 5], usize> = HashMap::new();
    for (n, r) in rows.iter().enumerate() {
        let key = [&r.day, &r.project, &r.kind, &r.target, &r.worktree];
        at.insert(key.map(Clone::clone), n);
    }
    let mut statement = conn.prepare(&format!(
        "SELECT {ENDED}, c.project, t.kind, t.target, c.worktree, c.commit_id, t.wall_ns,
           t.status = 'passed' AND c.filter IS NULL, t.cpu_ns IS NOT NULL,
           t.phases_reason IS NULL
         FROM command_run c JOIN command_target t ON t.command_id = c.id
         WHERE t.wall_ns > 0 ORDER BY c.started_ms"
    ))?;
    let mut measured = vec![[(0, Duration::ZERO); 2]; rows.len()];
    let mut found = statement.query([])?;
    while let Some(row) = found.next()? {
        let key = [
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ];
        let Some(n) = at.get(&key).copied() else {
            continue;
        };
        let day = &mut rows[n];
        for (at, sum) in measured[n].iter_mut().enumerate() {
            if row.get(8 + at)? {
                sum.0 += 1;
                sum.1 += duration(row, 6)?.unwrap_or_default();
            }
        }
        if day.first_commit.is_none() {
            day.first_commit = row.get(5)?;
        }
        if row.get(7)? {
            day.full.extend(duration(row, 6)?);
        }
    }
    for (day, [cpu, phases]) in rows.iter_mut().zip(measured) {
        let wall = |unknown: u64, (runs, wall): (u64, Duration)| {
            (day.runs.checked_sub(unknown) == Some(runs)).then_some(wall)
        };
        (day.cpu_wall, day.phases_wall) =
            (wall(day.cpu_unknown, cpu), wall(day.phases_unknown, phases));
    }
    Ok(())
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
