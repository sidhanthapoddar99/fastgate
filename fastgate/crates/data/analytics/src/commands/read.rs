//! Reading the kept commands, causes, day totals and disk days, for a status document.

mod activity;
pub(in crate::commands) mod causes;
mod days;
mod latest;
mod period;
mod recent;
mod targets;
mod versions;
mod window;

pub(in crate::commands) use recent::{columns, command, whole};

pub use activity::{Activity, Bucket, MOST_BUCKETS, StarterSums, Sums, activity};
pub use latest::{newest, newest_of_checkouts};
pub use period::{first_of_version, newest_end, project_of, projects, started_in};
pub use versions::versions;
pub use window::{Anchor, By, Find, Window, WindowAsk, window};

use super::disk::Last;
use super::{Cause, Command, Measured, Parts, ShownBy};
use crate::Reader;
use crate::commands::sums::{self, Source};
use crate::store::{COMMANDS_SCHEMA, SUMMARIES_SCHEMA};
use fastgate_diag::{Diagnostic, codes::home as code};
use rusqlite::{Connection, Row};
use std::collections::HashMap;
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
    pub command_days: Vec<CommandDayRow>,
    pub days: Vec<DayRow>,
    pub builds: Vec<BuildDay>,
    pub recipe_cache: Vec<RecipeDay>,
    pub disks: Vec<DiskDay>,
    /// Each disk's newest reading.
    pub disk_last: Vec<Last>,
}

/// Which commands the list holds: the newest `limit` of one project, or of every project.
///
/// Only projects are a filter, because every range a reader shows ends today: the newest
/// commands of a project, cut at `limit`, already hold the newest of any such range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listing<'a> {
    pub project: Option<&'a str>,
    /// Projects whose commands and causes take no place in the lists. The sums of the days hold
    /// them, each under its project.
    pub without: &'a [String],
    pub limit: usize,
}

impl Listing<'_> {
    /// The newest `limit` commands of every project.
    pub fn all(limit: usize) -> Self {
        Self {
            project: None,
            without: &[],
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
    /// The command that met it first. `None` when the store no longer keeps that.
    pub first: Option<ShownBy>,
    /// The newest command that met it.
    pub last: ShownBy,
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

/// The commands of one project that ended on one day, narrowed ones apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandDayRow {
    /// How many days before today they ended.
    pub age: u32,
    pub project: String,
    /// They were given `--filter` or `--case`.
    pub narrowed: bool,
    pub passed: u64,
    pub failed: u64,
    pub not_run: u64,
    pub interrupted: u64,
    /// The sums of the parts, without the stopped commands and those `parts_unknown` counts.
    pub parts: Parts,
    pub parts_unknown: u64,
    /// How long the passed and failed ones took, in milliseconds, as counts per bucket of
    /// [`crate::commands::spread`], ascending.
    pub whole: Vec<(i64, u64)>,
}

/// One day's totals of one target in one worktree, narrowed runs apart. A sum leaves out the runs
/// its `_unknown` counts, so it is a floor while that is not zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayRow {
    pub age: u32,
    pub day: String,
    pub project: String,
    pub kind: String,
    pub target: String,
    pub worktree: String,
    /// Its runs were given `--filter` or `--case`. A day with both kinds has a row of each.
    pub narrowed: bool,
    pub runs: u64,
    pub failed: u64,
    pub reused: u64,
    pub wall: Duration,
    pub saved: Duration,
    pub saved_unknown: u64,
    pub write_bytes: u64,
    pub write_unknown: u64,
    /// What its compilers wrote to memory, which no counter of a disk holds.
    pub ram_bytes: u64,
    pub ram_unknown: u64,
    /// What its reused passes would have written: an estimate from the passes before them.
    pub saved_bytes: u64,
    pub saved_bytes_unknown: u64,
    pub cpu: Duration,
    pub cpu_unknown: u64,
    /// The wall time of the runs whose processor time is in `cpu`.
    pub cpu_wall: Duration,
    pub build: Duration,
    pub test: Duration,
    pub phases_unknown: u64,
    /// The same for `build` and `test`: the wall time of the runs that said how it split.
    pub phases_wall: Duration,
    /// The commit of the day's first run here.
    pub first_commit: Option<String>,
    /// How long the passes of the whole target took, in milliseconds, as counts per bucket of
    /// [`crate::commands::spread`], ascending.
    pub full: Vec<(i64, u64)>,
}

/// The Cargo builds of one project on one day that had one reason to keep out of RAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildDay {
    pub age: u32,
    pub project: String,
    /// `None` for those whose files were in RAM.
    pub skipped: Option<String>,
    pub builds: u64,
}

/// Measured recipe steps, kept apart from the counts of Cargo builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeDay {
    pub age: u32,
    pub project: String,
    pub totals: super::RecipeTotals,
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
    // A count of the whole table needs no row read; the ones ahead and the oldest are found along
    // the index of starts.
    let (all, oldest_ms, ahead) = conn.query_row(
        "SELECT (SELECT count(*) FROM command_run),
           (SELECT min(started_ms) FROM command_run WHERE started_ms < ?1),
           (SELECT count(*) FROM command_run WHERE started_ms >= ?1)",
        [today.ends_ms],
        |row| Ok((unsigned(row.get(0)?), row.get(1)?, unsigned(row.get(2)?))),
    )?;
    let (source, stored) = match written >= SUMMARIES_SCHEMA {
        true => (Source::Queued(written), true),
        false => (Source::Every(written), false),
    };
    let added = sums::fold_all(conn, source)?;
    let mut ages = Ages::new(&today.day);
    let summed = (stored, &added);
    Ok(Read {
        commands: recent::recent(conn, written, commands, today.ends_ms)?,
        ahead,
        kept: all.saturating_sub(ahead),
        oldest_ms,
        causes: causes::seen(
            &causes::At {
                conn,
                before_ms: today.ends_ms,
                written,
                without: commands.without,
            },
            causes,
        )?,
        command_days: days::commands(conn, &mut ages, summed)?,
        days: targets::days(conn, &mut ages, (written, &added))?,
        builds: targets::builds(conn, &mut ages, (written, &added))?,
        recipe_cache: targets::recipe_cache(conn, &mut ages, written)?,
        disks: days::disks(conn, &today.day)?,
        disk_last: days::last(conn)?,
        today,
    })
}

/// Days before today of the days summaries are kept under, asked of SQLite's calendar once each.
pub(crate) struct Ages {
    today: String,
    known: HashMap<String, Option<u32>>,
}

impl Ages {
    pub(crate) fn new(today: &str) -> Self {
        Self {
            today: today.to_owned(),
            known: HashMap::new(),
        }
    }

    pub(crate) fn today(&self) -> &str {
        &self.today
    }

    /// How many days before today `day` is. `None` for a day after today, which a clock that was
    /// ahead wrote, and which is not read until it comes.
    pub(crate) fn of(&mut self, conn: &Connection, day: &str) -> rusqlite::Result<Option<u32>> {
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

pub(crate) fn lines(text: Option<&str>) -> Vec<String> {
    text.into_iter()
        .flat_map(str::lines)
        .map(str::to_owned)
        .collect()
}
