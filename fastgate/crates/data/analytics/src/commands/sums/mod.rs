//! The summaries the analytics read: each command added, in the transaction that keeps it, to
//! its local hour's sums, its session's state, and its starter's spreads.
//!
//! Every command any build keeps is queued by a trigger, so this adds what is queued, oldest first,
//! and empties the queue. Older builds' commands wait there until a build that knows the summaries
//! keeps one; a reader folds the waiting ones the same way, in memory, and adds them to what it
//! reads.

mod hour;
mod session;
pub(crate) mod spread;

use crate::commands::read::{Sums, duration, unsigned};
pub(crate) use hour::{Extra, Hour, HourKey};
use rusqlite::{Connection, Row, Transaction, params};
use session::{Run, Session};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// A command's starter: the agent's name, or `person`, `ci`, `script`, `unknown`, the way a
/// command's starter reads its kind and name.
pub(crate) const STARTER: &str = "CASE WHEN started_by = 'agent' AND agent IS NOT NULL THEN agent
   WHEN started_by IN ('person', 'ci', 'script') THEN started_by ELSE 'unknown' END";

/// An agent's session; a person's commands have none.
const SESSION: &str = "CASE WHEN started_by = 'agent' AND agent IS NOT NULL THEN agent_session END";

/// The wait kinds that mean the command waited for memory.
const MEMORY_WAITS: &str = "('memory', 'floor', 'cgroup', 'share-memory', 'pressure')";

/// How many of a command's started targets lack their processor time, their case counts and their
/// peak, in one sum: each costs SQLite about as much as the rest of the command's row, and no
/// command has 65536 targets.
const MISSING: &str = "sum(CASE WHEN t.wall_ns > 0 THEN (t.cpu_ns IS NULL)
     + (t.passed + t.failed + t.skipped + t.not_run IS NULL) * 65536
     + (t.peak_bytes IS NULL) * 4294967296 END)";

/// The local second a command ended in, which its day and hour are counted under, as the day
/// totals are.
const ENDED_S: &str = "(c.started_ms + c.whole_ns / 1000000) / 1000";

/// Each queued command with its started targets and reused passes added up, oldest first. A
/// target that never started ran nothing, so it lacks nothing.
fn queued_sql() -> String {
    format!(
        "SELECT c.project, {STARTER}, {SESSION}, c.exit, c.whole_ns, c.waited_ns, c.built_ns,
           c.tested_ns, c.waited_ns IS NOT NULL AND c.ready_ns IS NOT NULL
             AND c.built_ns IS NOT NULL AND c.tested_ns IS NOT NULL
             AND c.finished_ns IS NOT NULL,
           c.grant_bytes, coalesce(c.wait_kind IN {MEMORY_WAITS}, 0), c.started_ms, c.commit_id,
           c.args, date({ENDED_S}, 'unixepoch', 'localtime'),
           CAST(strftime('%H', {ENDED_S}, 'unixepoch', 'localtime') AS INTEGER),
           sum(t.passed + t.failed + t.skipped + t.not_run), sum(t.cpu_ns), max(t.peak_bytes),
           coalesce({MISSING}, 0),
           (SELECT count(*) FROM command_reused r WHERE r.command_id = c.id),
           (SELECT sum(saved_ns) FROM command_reused r WHERE r.command_id = c.id),
           (SELECT count(*) - count(saved_ns) FROM command_reused r WHERE r.command_id = c.id),
           c.filter IS NOT NULL
         FROM command_unsummed u JOIN command_run c ON c.id = u.id
           LEFT JOIN command_target t ON t.command_id = c.id AND t.wall_ns > 0
         GROUP BY c.id ORDER BY c.started_ms, c.id"
    )
}

/// One queued command, as the summaries take it.
struct Queued {
    key: HourKey,
    session: Option<String>,
    exit: i64,
    started_ms: i64,
    commit: Option<String>,
    args: Option<String>,
    sums: Sums,
}

impl Queued {
    fn of(row: &Row<'_>) -> rusqlite::Result<Self> {
        let exit: i64 = row.get(3)?;
        let parts: bool = row.get(8)?;
        let part = |at: usize| {
            duration(row, at).map(|d| match parts {
                true => d.unwrap_or_default(),
                false => Default::default(),
            })
        };
        let missing: i64 = row.get(19)?;
        let (cpu_missing, tests_missing) = (missing % 65536 > 0, missing / 65536 % 65536 > 0);
        let grant: Option<i64> = row.get(9)?;
        let count = |at: usize| {
            Ok::<_, rusqlite::Error>(row.get::<_, Option<i64>>(at)?.map_or(0, unsigned))
        };
        let sums = Sums {
            runs: 1,
            passed: u64::from(exit == 0),
            failed: u64::from(exit == 1),
            not_run: u64::from(!matches!(exit, 0 | 1 | 130)),
            interrupted: u64::from(exit == 130),
            whole: duration(row, 4)?.unwrap_or_default(),
            waited: part(5)?,
            built: part(6)?,
            tested: part(7)?,
            parts_unknown: u64::from(!parts),
            tests: if tests_missing { 0 } else { count(16)? },
            tests_unknown: u64::from(tests_missing),
            reused: count(20)?,
            saved: duration(row, 21)?.unwrap_or_default(),
            saved_unknown: count(22)?,
            cpu: match cpu_missing {
                true => Default::default(),
                false => duration(row, 17)?.unwrap_or_default(),
            },
            cpu_unknown: u64::from(cpu_missing),
            reserved_most: grant.map(unsigned),
            reserved_unknown: u64::from(grant.is_none()),
            peak_most: row.get::<_, Option<i64>>(18)?.map(unsigned),
            peak_unknown: u64::from(missing / 4_294_967_296 > 0),
            waited_memory: count(10)?,
        };
        Ok(Self {
            key: HourKey {
                day: row.get(14)?,
                hour: row.get(15)?,
                starter: row.get(1)?,
                project: row.get(0)?,
                narrowed: row.get(23)?,
            },
            session: row.get(2)?,
            exit,
            started_ms: row.get(11)?,
            commit: row.get(12)?,
            args: row.get(13)?,
            sums,
        })
    }

    fn extra(&self) -> Extra {
        let asks = |flag: &str| self.args.as_deref().is_some_and(|a| a.contains(flag));
        Extra {
            everything: u64::from(asks("\"--all\"")),
            no_cache: u64::from(asks("\"--no-cache\"")),
            args_unknown: u64::from(self.args.is_none()),
            in_session: u64::from(self.session.is_some()),
            same_again: 0,
        }
    }
}

/// One session's day: the day, starter, narrowed or not, and session.
pub(crate) type SessionDay = (String, String, bool, String);

/// One spread's bucket: the day, starter, narrowed or not, `gap` or `green`, and the bucket.
pub(crate) type SpreadKey = (String, String, bool, &'static str, i64);

/// What the queued commands add, gathered before it is written so each row is written once.
#[derive(Default)]
pub(crate) struct Added {
    pub(crate) hours: BTreeMap<HourKey, Hour>,
    pub(crate) session_days: BTreeSet<SessionDay>,
    pub(crate) spreads: BTreeMap<SpreadKey, i64>,
    sessions: HashMap<String, Session>,
}

/// Every queued command folded into what it adds, oldest first, without writing it.
pub(crate) fn queued(conn: &Connection) -> rusqlite::Result<Added> {
    let mut added = Added::default();
    let mut statement = conn.prepare_cached(&queued_sql())?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        added.take(conn, Queued::of(row)?)?;
    }
    Ok(added)
}

/// Adds every queued command to the summaries and empties the queue, in `tx`.
pub(crate) fn add_queued(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    queued(tx)?.write(tx)?;
    tx.execute("DELETE FROM command_unsummed", [])?;
    Ok(())
}

impl Added {
    fn take(&mut self, conn: &Connection, q: Queued) -> rusqlite::Result<()> {
        let mut extra = q.extra();
        if let Some(key) = &q.session {
            let session = match self.sessions.entry(key.clone()) {
                Entry::Occupied(found) => found.into_mut(),
                Entry::Vacant(new) => new.insert(Session::load(conn, key)?),
            };
            let after = session.follow(&Run {
                project: &q.key.project,
                exit: q.exit,
                started_ms: q.started_ms,
                day: &q.key.day,
                commit: q.commit.as_deref(),
                args: q.args.as_deref(),
            });
            extra.same_again = u64::from(after.same_again);
            let (day, starter, narrowed) = (&q.key.day, &q.key.starter, q.key.narrowed);
            self.session_days
                .insert((day.clone(), starter.clone(), narrowed, key.clone()));
            let mut spread = |kind, bucket| {
                *self
                    .spreads
                    .entry((day.clone(), starter.clone(), narrowed, kind, bucket))
                    .or_default() += 1;
            };
            if let Some(ms) = after.gap_ms {
                spread("gap", spread::bucket_of(ms));
            }
            if let Some(runs) = after.green {
                spread("green", i64::from(runs));
            }
        }
        let hour = self
            .hours
            .entry(q.key)
            .or_insert_with(|| Hour::new(q.started_ms));
        hour.add(&q.sums, &extra, q.started_ms);
        Ok(())
    }

    fn write(&self, tx: &Transaction<'_>) -> rusqlite::Result<()> {
        for (key, hour) in &self.hours {
            hour::upsert(tx, key, hour)?;
        }
        for (day, starter, narrowed, session) in &self.session_days {
            tx.prepare_cached(
                "INSERT OR IGNORE INTO session_day (day, starter, narrowed, session)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![day, starter, narrowed, session])?;
        }
        for ((day, starter, narrowed, kind, bucket), n) in &self.spreads {
            tx.prepare_cached(
                "INSERT INTO starter_spread (day, starter, narrowed, kind, bucket, n)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (day, starter, narrowed, kind, bucket) DO UPDATE SET n = n + excluded.n",
            )?
            .execute(params![day, starter, narrowed, kind, bucket, n])?;
        }
        for (key, session) in &self.sessions {
            session.save(tx, key)?;
        }
        Ok(())
    }
}
