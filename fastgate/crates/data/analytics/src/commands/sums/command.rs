//! One queued command as the summaries take it: one row with its started targets and reused passes
//! added up.

use super::Source;
use super::days::{DayCommand, DayKey};
use super::hour::{Extra, HourKey};
use crate::commands::read::{Sums, duration, unsigned};
use crate::store::{ASKED_SCHEMA, STARTER_SCHEMA};
use rusqlite::Row;

/// A command's starter: the agent's name, or `person`, `ci`, `script`, `unknown`, the way a
/// command's starter reads its kind and name.
const STARTER: &str = "CASE WHEN c.started_by = 'agent' AND c.agent IS NOT NULL THEN c.agent
   WHEN c.started_by IN ('person', 'ci', 'script') THEN c.started_by ELSE 'unknown' END";

/// An agent's session; a person's commands have none.
const SESSION: &str =
    "CASE WHEN c.started_by = 'agent' AND c.agent IS NOT NULL THEN c.agent_session END";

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
pub(super) const ENDED_S: &str = "(c.started_ms + c.whole_ns / 1000000) / 1000";

/// Each command of `source` with its started targets and reused passes added up, oldest first. A
/// target that never started ran nothing, so it lacks nothing.
pub(super) fn sql(source: Source) -> String {
    format!(
        "SELECT c.project, {starter}, {session}, c.exit, c.whole_ns, c.waited_ns, c.built_ns,
           c.tested_ns, c.waited_ns IS NOT NULL AND c.ready_ns IS NOT NULL
             AND c.built_ns IS NOT NULL AND c.tested_ns IS NOT NULL
             AND c.finished_ns IS NOT NULL,
           {grant}, coalesce({wait} IN {MEMORY_WAITS}, 0), c.started_ms, c.commit_id,
           {args}, date({ENDED_S}, 'unixepoch', 'localtime'),
           CAST(strftime('%H', {ENDED_S}, 'unixepoch', 'localtime') AS INTEGER),
           sum(t.passed + t.failed + t.skipped + t.not_run), sum(t.cpu_ns), max(t.peak_bytes),
           coalesce({MISSING}, 0),
           (SELECT count(*) FROM command_reused r WHERE r.command_id = c.id),
           (SELECT sum(saved_ns) FROM command_reused r WHERE r.command_id = c.id),
           (SELECT count(*) - count(saved_ns) FROM command_reused r WHERE r.command_id = c.id),
           c.filter IS NOT NULL, c.ready_ns, c.finished_ns
         FROM {from}
           LEFT JOIN command_target t ON t.command_id = c.id AND t.wall_ns > 0
         GROUP BY c.id ORDER BY c.started_ms, c.id",
        from = source.commands(),
        starter = match source.column(STARTER, STARTER_SCHEMA) {
            "NULL" => "'unknown'",
            starter => starter,
        },
        session = source.column(SESSION, STARTER_SCHEMA),
        grant = source.column("c.grant_bytes", ASKED_SCHEMA),
        wait = source.column("c.wait_kind", ASKED_SCHEMA),
        args = source.column("c.args", ASKED_SCHEMA),
    )
}

/// One queued command, as the summaries take it.
pub(super) struct Queued {
    pub(super) key: HourKey,
    pub(super) session: Option<String>,
    pub(super) exit: i64,
    pub(super) started_ms: i64,
    pub(super) commit: Option<String>,
    pub(super) args: Option<String>,
    pub(super) sums: Sums,
    /// What it adds to its day's commands, and its whole time when it passed or failed.
    pub(super) day: DayCommand,
    pub(super) whole_ms: Option<u64>,
}

impl Queued {
    pub(super) fn of(row: &Row<'_>) -> rusqlite::Result<Self> {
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
        let whole = duration(row, 4)?.unwrap_or_default();
        let parts = match parts {
            true => Some([
                part(5)?,
                duration(row, 24)?.unwrap_or_default(),
                part(6)?,
                part(7)?,
                duration(row, 25)?.unwrap_or_default(),
            ]),
            false => None,
        };
        Ok(Self {
            day: DayCommand::of(exit, parts),
            whole_ms: matches!(exit, 0 | 1)
                .then(|| u64::try_from(whole.as_millis()).unwrap_or(u64::MAX)),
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

    pub(super) fn extra(&self) -> Extra {
        let asks = |flag: &str| self.args.as_deref().is_some_and(|a| a.contains(flag));
        Extra {
            everything: u64::from(asks("\"--all\"")),
            no_cache: u64::from(asks("\"--no-cache\"")),
            args_unknown: u64::from(self.args.is_none()),
            in_session: u64::from(self.session.is_some()),
            same_again: 0,
            same_again_full: 0,
        }
    }
}

impl Queued {
    /// The key of its day's commands.
    pub(super) fn day_key(&self) -> DayKey {
        (
            self.key.day.clone(),
            self.key.project.clone(),
            self.key.narrowed,
        )
    }
}
