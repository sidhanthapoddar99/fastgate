//! Reading the kept commands, causes, day totals and disk days, for a status document.

mod activity;
mod causes;
mod days;
mod recent;

pub use activity::{Activity, Bucket, MOST_BUCKETS, StarterSums, Sums, activity};

use super::disk::Last;
use super::{Cause, Command, Measured, Parts};
use crate::Reader;
use crate::store::COMMANDS_SCHEMA;
use fastgate_diag::{Diagnostic, codes::home as code};
use rusqlite::{Connection, Row};
use std::time::Duration;

/// What the store keeps of every command, read in one snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Read {
    /// What every age counts from.
    pub today: Today,
    /// The newest commands, newest first.
    pub commands: Vec<Command>,
    /// How many commands dated after today the store keeps. The clock was ahead when they ran, so
    /// nothing else here counts them until their day comes.
    pub ahead: u64,
    /// How many other commands it keeps, and when the oldest started.
    pub kept: u64,
    pub oldest_ms: Option<i64>,
    /// The causes seen last, newest first.
    pub causes: Vec<Seen>,
    pub wholes: Vec<WholeRow>,
    pub days: Vec<DayRow>,
    pub disks: Vec<DiskDay>,
    /// Each disk's newest reading.
    pub disk_last: Vec<Last>,
}

/// Which commands the list holds: the newest `limit` of one project, or of every project.
///
/// Only the project is a filter, because every range a reader shows ends today: the newest
/// commands of a project, cut at `limit`, already hold the newest of any such range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listing<'a> {
    pub project: Option<&'a str>,
    pub limit: usize,
}

impl Listing<'_> {
    /// The newest `limit` commands of every project.
    pub fn all(limit: usize) -> Self {
        Self {
            project: None,
            limit,
        }
    }
}

/// Today on this computer's calendar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Today {
    /// As `YYYY-MM-DD`.
    pub day: String,
    pub starts_ms: i64,
    /// When tomorrow starts, and every age is one more.
    pub ends_ms: i64,
}

/// A cause, how often it was seen and where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub project: String,
    pub key: String,
    pub cause: Cause,
    /// `failed` or `not_run`, as it was met last.
    pub status: String,
    pub first_ms: i64,
    /// The commit it was first met at, while that command is kept.
    pub first_commit: Option<String>,
    pub last_ms: i64,
    /// How many commands met it.
    pub commands: u32,
    /// The newest command that met it.
    pub last_command: String,
    /// The tests that met it in that command, and how many there were.
    pub cases: Vec<String>,
    pub case_count: u32,
    /// How to run that failure again, and its log.
    pub rerun: Option<String>,
    pub log: Option<String>,
    /// Where it was met, newest first.
    pub places: Vec<Place>,
}

/// One worktree a cause was met in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub worktree: String,
    pub last_ms: i64,
    /// The newest time the same work passed here, before or after the failure. Work that ran with
    /// a filter counts only against a failure under the same filter.
    pub passed: Option<Passed>,
    /// How many times it came back here after a pass.
    pub came_back: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passed {
    pub at_ms: i64,
    pub commit: Option<String>,
}

/// How long one command took and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WholeRow {
    /// How many days before today it ended.
    pub age: u32,
    pub project: String,
    pub exit: u8,
    pub whole: Duration,
    pub parts: Option<Parts>,
}

/// One day's totals of one target in one worktree. A sum leaves out the runs its `_unknown`
/// counts, so it is a floor while that is not zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayRow {
    pub age: u32,
    pub day: String,
    pub project: String,
    pub kind: String,
    pub target: String,
    pub worktree: String,
    pub runs: u64,
    pub failed: u64,
    pub reused: u64,
    pub wall: Duration,
    pub saved: Duration,
    pub saved_unknown: u64,
    pub write_bytes: u64,
    pub write_unknown: u64,
    pub cpu: Duration,
    pub cpu_unknown: u64,
    /// The wall time of the runs whose processor time is in `cpu`. `None` when the kept commands do
    /// not show every one of them.
    pub cpu_wall: Option<Duration>,
    pub build: Duration,
    pub test: Duration,
    pub phases_unknown: u64,
    /// The same for `build` and `test`: the wall time of the runs that said how it split.
    pub phases_wall: Option<Duration>,
    /// The commit of the day's first run here.
    pub first_commit: Option<String>,
    /// How long each pass of the whole target took, oldest first.
    pub full: Vec<Duration>,
}

/// What one disk took on one day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskDay {
    pub age: u32,
    pub day: String,
    pub disk: String,
    pub bytes: u64,
    /// When the counting of this day's bytes began. It is before the day when no command ran
    /// around midnight.
    pub since_ms: i64,
    /// Some writes could not be counted, so `bytes` is a floor.
    pub partial: bool,
}

/// Reads the commands `listing` names, the newest `causes`, and every day's numbers, as they
/// stand at `now_ms`. `None` for a store an older fastgate made and this one has not written yet,
/// which holds none of it.
pub fn read(
    reader: &Reader,
    now_ms: i64,
    (commands, causes): (Listing<'_>, usize),
) -> fastgate_diag::Result<Option<Read>> {
    let written = reader.schema().written;
    if written < COMMANDS_SCHEMA {
        return Ok(None);
    }
    reader.in_one_snapshot(|reader| {
        read_rows(reader.connection(), written, now_ms, (commands, causes))
            .map(Some)
            .map_err(|e| {
                let cause = format!("reading the kept commands from the store failed: {e}");
                Diagnostic::error(&code::STORE_OPEN, cause).boxed()
            })
    })
}

fn read_rows(
    conn: &Connection,
    written: u32,
    now_ms: i64,
    (commands, causes): (Listing<'_>, usize),
) -> rusqlite::Result<Read> {
    let today = today(conn, now_ms)?;
    let (kept, oldest_ms, ahead) = conn.query_row(
        "SELECT count(*) FILTER (WHERE started_ms < ?1),
           min(started_ms) FILTER (WHERE started_ms < ?1),
           count(*) FILTER (WHERE started_ms >= ?1)
         FROM command_run",
        [today.ends_ms],
        |row| Ok((unsigned(row.get(0)?), row.get(1)?, unsigned(row.get(2)?))),
    )?;
    Ok(Read {
        commands: recent::recent(conn, written, commands, today.ends_ms)?,
        ahead,
        kept,
        oldest_ms,
        causes: causes::seen(conn, causes, today.ends_ms)?,
        wholes: days::wholes(conn, &today.day)?,
        days: days::days(conn, &today.day)?,
        disks: days::disks(conn, &today.day)?,
        disk_last: days::last(conn)?,
        today,
    })
}

/// Today on this computer's calendar at `now_ms`.
fn today(conn: &Connection, now_ms: i64) -> rusqlite::Result<Today> {
    conn.query_row(
        "SELECT date(?1, 'unixepoch', 'localtime'),
           1000 * unixepoch(?1, 'unixepoch', 'localtime', 'start of day', 'utc'),
           1000 * unixepoch(?1, 'unixepoch', 'localtime', 'start of day', '+1 day', 'utc')",
        [now_ms.div_euclid(1000)],
        |row| {
            Ok(Today {
                day: row.get(0)?,
                starts_ms: row.get(1)?,
                ends_ms: row.get(2)?,
            })
        },
    )
}

/// The five parts in the columns from `at`, or `None` when they are unknown.
fn parts(row: &Row<'_>, at: usize) -> rusqlite::Result<Option<Parts>> {
    let part = |n: usize| duration(row, at + n);
    let parts = (part(0)?, part(1)?, part(2)?, part(3)?, part(4)?);
    let (Some(waited), Some(ready), Some(built), Some(tested), Some(finished)) = parts else {
        return Ok(None);
    };
    Ok(Some(Parts {
        waited,
        ready,
        built,
        tested,
        finished,
    }))
}

/// A number with its reason when it is missing. A row with neither was written by a build that
/// had no words for it, and stays unknown.
fn measured<T>(value: Option<T>, reason: Option<String>) -> Measured<T> {
    value.ok_or_else(|| reason.unwrap_or_else(|| "the store gives no reason".to_owned()))
}

pub(crate) fn duration(row: &Row<'_>, at: usize) -> rusqlite::Result<Option<Duration>> {
    Ok(row
        .get::<_, Option<i64>>(at)?
        .map(|ns| Duration::from_nanos(unsigned(ns))))
}

pub(crate) fn unsigned(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

fn lines(text: Option<&str>) -> Vec<String> {
    text.into_iter()
        .flat_map(str::lines)
        .map(str::to_owned)
        .collect()
}
