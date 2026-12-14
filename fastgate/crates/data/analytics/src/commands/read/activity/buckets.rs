//! The sums of each local hour of the last 7 days and of each kept day, per starter and project.
//! SQLite adds up every command once, by hour for the newest days and by day before them; the
//! hours of a day are then added into it here.

use super::Columns;
use super::clock::{Clock, DAY_MS, HOUR_MS};
use crate::commands::read::{duration, unsigned};
use rusqlite::{Connection, Row, params};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// Today and the days before it that have hour buckets.
pub(super) const HOUR_DAYS: u32 = 7;

/// The wait kinds that mean the command waited for memory.
const MEMORY_WAITS: &str = "('memory', 'floor', 'cgroup', 'share-memory', 'pressure')";

/// One hour or day of one starter in one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bucket {
    /// Days before today, by the local calendar, and the day itself as `YYYY-MM-DD`.
    pub age: u32,
    pub day: String,
    /// The local hour, 0 to 23, in an hour bucket; `None` in a day bucket.
    pub hour: Option<u8>,
    /// The agent's name, or `person`, `ci`, `script`, `unknown`.
    pub starter: String,
    pub project: String,
    pub sums: Sums,
}

/// What the commands of one bucket add up to. A sum leaves out the commands its `_unknown` counts,
/// so it is a floor while that is not zero.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sums {
    pub runs: u64,
    pub passed: u64,
    pub failed: u64,
    pub not_run: u64,
    pub interrupted: u64,
    pub whole: Duration,
    pub waited: Duration,
    pub built: Duration,
    pub tested: Duration,
    pub parts_unknown: u64,
    /// Test cases run, from the targets' own counts.
    pub tests: u64,
    pub tests_unknown: u64,
    /// Targets that used an earlier pass and the time that saved; `saved_unknown` counts targets.
    pub reused: u64,
    pub saved: Duration,
    pub saved_unknown: u64,
    pub cpu: Duration,
    pub cpu_unknown: u64,
    /// The largest grant of one command and the largest peak of one target. `None`: none known.
    pub reserved_most: Option<u64>,
    pub reserved_unknown: u64,
    pub peak_most: Option<u64>,
    pub peak_unknown: u64,
    /// Commands whose longest wait was for memory.
    pub waited_memory: u64,
}

impl Sums {
    fn add(&mut self, o: &Self) {
        let counts = [
            (&mut self.runs, o.runs),
            (&mut self.passed, o.passed),
            (&mut self.failed, o.failed),
            (&mut self.not_run, o.not_run),
            (&mut self.interrupted, o.interrupted),
            (&mut self.parts_unknown, o.parts_unknown),
            (&mut self.tests, o.tests),
            (&mut self.tests_unknown, o.tests_unknown),
            (&mut self.reused, o.reused),
            (&mut self.saved_unknown, o.saved_unknown),
            (&mut self.cpu_unknown, o.cpu_unknown),
            (&mut self.reserved_unknown, o.reserved_unknown),
            (&mut self.peak_unknown, o.peak_unknown),
            (&mut self.waited_memory, o.waited_memory),
        ];
        for (sum, n) in counts {
            *sum += n;
        }
        let times = [
            (&mut self.whole, o.whole),
            (&mut self.waited, o.waited),
            (&mut self.built, o.built),
            (&mut self.tested, o.tested),
            (&mut self.saved, o.saved),
            (&mut self.cpu, o.cpu),
        ];
        for (sum, t) in times {
            *sum += t;
        }
        self.reserved_most = self.reserved_most.max(o.reserved_most);
        self.peak_most = self.peak_most.max(o.peak_most);
    }
}

/// Each command's reused passes and what they saved.
const PER_REUSED: &str = "SELECT command_id, count(*) AS reused, sum(saved_ns) AS saved_ns,
     count(*) - count(saved_ns) AS saved_missing
   FROM command_reused GROUP BY command_id";

/// How many of a command's started targets lack their processor time, their case counts and their
/// peak, in one sum: each costs SQLite about as much as the rest of the command's row, and no
/// command has 65536 targets.
const MISSING: &str = "sum(CASE WHEN t.wall_ns > 0 THEN (t.cpu_ns IS NULL)
     + (t.passed + t.failed + t.skipped + t.not_run IS NULL) * 65536
     + (t.peak_bytes IS NULL) * 4294967296 END)";

/// One row per command with its started targets added up, read in the order the commands are
/// kept so SQLite needs no sort. A target that never started ran nothing, so it lacks nothing.
/// The two tables share no column name, so the commands' columns need no alias.
fn per_command(c: &Columns) -> String {
    format!(
        "SELECT c.id, c.project, {starter} AS starter, c.exit, c.whole_ns, c.waited_ns, c.built_ns,
           c.tested_ns, c.waited_ns IS NOT NULL AND c.ready_ns IS NOT NULL
             AND c.built_ns IS NOT NULL AND c.tested_ns IS NOT NULL
             AND c.finished_ns IS NOT NULL AS parts,
           {grant} AS grant_bytes, coalesce({wait} IN {MEMORY_WAITS}, 0) AS memory, c.started_ms,
           c.started_ms + c.whole_ns / 1000000 AS end_ms,
           sum(t.passed + t.failed + t.skipped + t.not_run) AS tests, sum(t.cpu_ns) AS cpu_ns,
           max(t.peak_bytes) AS peak, coalesce({MISSING}, 0) AS missing
         FROM command_run c LEFT JOIN command_target t ON t.command_id = c.id AND t.wall_ns > 0
         WHERE c.started_ms < ?2 GROUP BY c.rowid",
        starter = c.starter,
        grant = c.grant_bytes,
        wait = c.wait_kind,
    )
}

fn sql(clock: &Clock, c: &Columns) -> String {
    format!(
        "WITH r AS ({PER_REUSED}), k AS ({per_command}),
         e AS (SELECT *, ?1 - {local} / {DAY_MS} AS age,
             ({local} % {DAY_MS}) / {HOUR_MS} AS local_hour,
             missing % 65536 > 0 AS cpu_missing, missing / 65536 % 65536 > 0 AS tests_missing,
             missing / 4294967296 > 0 AS peak_missing
           FROM k)
         SELECT age, date((?1 - age) * 86400, 'unixepoch'),
           CASE WHEN age < ?3 THEN local_hour END AS hour, starter, project,
           count(*), count(*) FILTER (WHERE exit = 0), count(*) FILTER (WHERE exit = 1),
           count(*) FILTER (WHERE exit NOT IN (0, 1, 130)), count(*) FILTER (WHERE exit = 130),
           sum(whole_ns), sum(waited_ns) FILTER (WHERE parts), sum(built_ns) FILTER (WHERE parts),
           sum(tested_ns) FILTER (WHERE parts), count(*) FILTER (WHERE NOT parts),
           sum(coalesce(tests, 0)) FILTER (WHERE NOT tests_missing),
           count(*) FILTER (WHERE tests_missing),
           sum(r.reused), sum(r.saved_ns), sum(r.saved_missing),
           sum(coalesce(cpu_ns, 0)) FILTER (WHERE NOT cpu_missing),
           count(*) FILTER (WHERE cpu_missing),
           max(grant_bytes), count(*) - count(grant_bytes),
           max(peak), count(*) FILTER (WHERE peak_missing),
           sum(memory), min(started_ms)
         FROM e LEFT JOIN r ON r.command_id = e.id
         WHERE age >= 0 GROUP BY age, hour, starter, project
         ORDER BY age, hour DESC, starter, project",
        per_command = per_command(c),
        local = clock.local("end_ms"),
    )
}

/// The sums from column `at` on.
fn sums(row: &Row<'_>, at: usize) -> rusqlite::Result<Sums> {
    let count =
        |n: usize| Ok::<_, rusqlite::Error>(row.get::<_, Option<i64>>(at + n)?.map_or(0, unsigned));
    let time = |n: usize| duration(row, at + n).map(Option::unwrap_or_default);
    let most =
        |n: usize| Ok::<_, rusqlite::Error>(row.get::<_, Option<i64>>(at + n)?.map(unsigned));
    Ok(Sums {
        runs: count(0)?,
        passed: count(1)?,
        failed: count(2)?,
        not_run: count(3)?,
        interrupted: count(4)?,
        whole: time(5)?,
        waited: time(6)?,
        built: time(7)?,
        tested: time(8)?,
        parts_unknown: count(9)?,
        tests: count(10)?,
        tests_unknown: count(11)?,
        reused: count(12)?,
        saved: time(13)?,
        saved_unknown: count(14)?,
        cpu: time(15)?,
        cpu_unknown: count(16)?,
        reserved_most: most(17)?,
        reserved_unknown: count(18)?,
        peak_most: most(19)?,
        peak_unknown: count(20)?,
        waited_memory: count(21)?,
    })
}

/// The two lists, bounded, with what the bound left out.
#[derive(Default)]
pub(super) struct Lists {
    pub(super) hours: Vec<Bucket>,
    pub(super) days: Vec<Bucket>,
    pub(super) left_out: u64,
    pub(super) oldest_ms: Option<i64>,
    /// Where each day of the hour buckets is in `days`, and the days that found no room.
    day_at: HashMap<(u32, String, String), usize>,
    dropped: HashSet<(u32, String, String)>,
}

pub(super) fn read(
    conn: &Connection,
    clock: &Clock,
    columns: &Columns,
    most: usize,
) -> rusqlite::Result<Lists> {
    let mut statement = conn.prepare(&sql(clock, columns))?;
    let mut rows = statement.query(params![clock.today_number, clock.before_ms, HOUR_DAYS])?;
    let mut lists = Lists::default();
    while let Some(row) = rows.next()? {
        let bucket = Bucket {
            age: row.get(0)?,
            day: row.get(1)?,
            hour: row.get(2)?,
            starter: row.get(3)?,
            project: row.get(4)?,
            sums: sums(row, 5)?,
        };
        let started: i64 = row.get(27)?;
        lists.oldest_ms = Some(lists.oldest_ms.map_or(started, |o| o.min(started)));
        lists.take(bucket, most);
    }
    lists
        .days
        .sort_by(|a, b| (a.age, &a.starter, &a.project).cmp(&(b.age, &b.starter, &b.project)));
    Ok(lists)
}

impl Lists {
    /// Keeps a bucket that comes newest first while there is room, and adds an hour into its day.
    fn take(&mut self, bucket: Bucket, most: usize) {
        if bucket.hour.is_none() {
            return self.keep_day(bucket, most);
        }
        let key = (bucket.age, bucket.starter.clone(), bucket.project.clone());
        if let Some(&at) = self.day_at.get(&key) {
            self.days[at].sums.add(&bucket.sums);
        } else if self.days.len() < most {
            self.day_at.insert(key, self.days.len());
            self.days.push(Bucket {
                hour: None,
                ..bucket.clone()
            });
        } else if self.dropped.insert(key) {
            self.left_out += 1;
        }
        match self.hours.len() < most {
            true => self.hours.push(bucket),
            false => self.left_out += 1,
        }
    }

    fn keep_day(&mut self, bucket: Bucket, most: usize) {
        match self.days.len() < most {
            true => self.days.push(bucket),
            false => self.left_out += 1,
        }
    }
}
