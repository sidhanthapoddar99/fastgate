//! The numbers of each day, with each day's distance from today: the day totals, the summaries of
//! the commands and targets of each day with the commands still queued for them, and the disks.

use super::{Ages, CommandDayRow, DayRow, DiskDay, duration, unsigned};
use crate::commands::disk::{Last, last_row};
use crate::commands::sums::{Added, DayCommand, TargetKey, TargetSum};
use crate::commands::{KEEP_DAYS, Parts};
use rusqlite::{Connection, params};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

/// Days from a `YYYY-MM-DD` in `column` to today. A row dated after today was made with the clock
/// ahead, and one before the kept days is past every range, so neither is read.
fn age(column: &str) -> String {
    format!("CAST(julianday(?1) - julianday({column}) AS INTEGER)")
}

/// What the summaries add, and whether the store keeps them: one from before them has only what
/// was folded from every kept command.
type Summed<'a> = (bool, &'a Added);

/// A day of a project's commands, oldest first, narrowed ones apart.
type DayOrder = (Reverse<u32>, String, bool);

/// Counts per bucket of a spread.
type Counts = BTreeMap<i64, u64>;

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
fn back() -> String {
    format!("-{KEEP_DAYS} days")
}

/// The age of `day` when it is one of the days read: today or up to [`KEEP_DAYS`] before it.
fn kept_age(conn: &Connection, ages: &mut Ages, day: &str) -> rusqlite::Result<Option<u32>> {
    Ok(ages.of(conn, day)?.filter(|age| *age <= KEEP_DAYS))
}

pub(super) fn days(
    conn: &Connection,
    ages: &mut Ages,
    summed: Summed<'_>,
) -> rusqlite::Result<Vec<DayRow>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {}, day, project, kind, target, worktree, runs, failed, reused, wall_ns,
           saved_ns, saved_unknown, write_bytes, write_unknown, cpu_ns, cpu_unknown, build_ns,
           test_ns, phases_unknown
         FROM day_total WHERE day BETWEEN date(?1, ?2) AND ?1
         ORDER BY day, project, kind, target, worktree",
        age("day")
    ))?;
    let rows = statement.query_map(params![ages.today(), back()], |row| {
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
    add_passes(conn, ages, summed, &mut rows)?;
    Ok(rows)
}

/// Gives each day its first commit, its full passes' times, and the wall time of the runs whose
/// processor time is known, and of those whose phases are, from the targets' summaries. The two
/// wall times are known only when every run the day counts is summed.
fn add_passes(
    conn: &Connection,
    ages: &Ages,
    (stored, added): Summed<'_>,
    rows: &mut [DayRow],
) -> rusqlite::Result<()> {
    let key = |r: &DayRow| -> TargetKey {
        let (d, p, k, t, w) = (&r.day, &r.project, &r.kind, &r.target, &r.worktree);
        (d.clone(), p.clone(), k.clone(), t.clone(), w.clone())
    };
    let mut sums: HashMap<TargetKey, TargetSum> = HashMap::new();
    let mut fulls: HashMap<TargetKey, Counts> = HashMap::new();
    if stored {
        read_target_days(conn, ages.today(), &mut sums, &mut fulls)?;
    }
    for (k, t) in &added.targets {
        sums.entry(k.clone()).or_default().add(t);
    }
    for ((k, bucket), n) in &added.fulls {
        *fulls
            .entry(k.clone())
            .or_default()
            .entry(*bucket)
            .or_default() += unsigned(*n);
    }
    for day in rows.iter_mut() {
        let k = key(day);
        if let Some(t) = sums.get(&k) {
            day.first_commit = t.first.as_ref().map(|(_, commit)| commit.clone());
            let wall = |unknown: u64, runs: u64, wall: Duration| {
                (day.runs.checked_sub(unknown) == Some(runs)).then_some(wall)
            };
            day.cpu_wall = wall(day.cpu_unknown, t.cpu_runs, t.cpu_wall);
            day.phases_wall = wall(day.phases_unknown, t.phases_runs, t.phases_wall);
        }
        if let Some(full) = fulls.remove(&k) {
            day.full = full.into_iter().collect();
        }
    }
    Ok(())
}

fn read_target_days(
    conn: &Connection,
    today: &str,
    sums: &mut HashMap<TargetKey, TargetSum>,
    fulls: &mut HashMap<TargetKey, Counts>,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(
        "SELECT day, project, kind, target, worktree, first_ms, first_commit, cpu_runs,
           cpu_wall_ns, phases_runs, phases_wall_ns
         FROM target_day WHERE day BETWEEN date(?1, ?2) AND ?1",
    )?;
    let mut rows = statement.query(params![today, back()])?;
    while let Some(row) = rows.next()? {
        let key: TargetKey = (
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        );
        let (first_ms, commit): (Option<i64>, Option<String>) = (row.get(5)?, row.get(6)?);
        let time = |at: usize| duration(row, at).map(Option::unwrap_or_default);
        let t = TargetSum {
            first: first_ms.zip(commit),
            cpu_runs: unsigned(row.get(7)?),
            cpu_wall: time(8)?,
            phases_runs: unsigned(row.get(9)?),
            phases_wall: time(10)?,
        };
        sums.entry(key).or_default().add(&t);
    }
    let mut statement = conn.prepare_cached(
        "SELECT day, project, kind, target, worktree, bucket, n FROM target_full_spread
         WHERE day BETWEEN date(?1, ?2) AND ?1",
    )?;
    let mut rows = statement.query(params![today, back()])?;
    while let Some(row) = rows.next()? {
        let key: TargetKey = (
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        );
        *fulls
            .entry(key)
            .or_default()
            .entry(row.get(5)?)
            .or_default() += unsigned(row.get(6)?);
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
