//! Each local day's commands of one project, and each day of one target in one worktree: what the
//! day lists of the commands read show beside the day totals.

use super::command::ENDED_S;
use super::{Added, Source, spread};
use crate::timings::nanos;
use rusqlite::{Connection, Transaction, params};
use std::time::Duration;

/// A day, a project, and whether its commands were narrowed.
pub(crate) type DayKey = (String, String, bool);

/// A day, a project, a kind, a target and a worktree, as the day totals key them.
pub(crate) type TargetKey = (String, String, String, String, String);

/// What one day's commands of one project add up to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DayCommand {
    pub(crate) passed: u64,
    pub(crate) failed: u64,
    pub(crate) not_run: u64,
    pub(crate) interrupted: u64,
    /// The sums of the five parts: waited, ready, built, tested, finished. A stopped command's
    /// time says nothing of how a run goes, so it adds neither parts nor an unknown.
    pub(crate) parts: [Duration; 5],
    pub(crate) parts_unknown: u64,
}

impl DayCommand {
    /// One command that ended with `exit`, with its parts when it split its time.
    pub(super) fn of(exit: i64, parts: Option<[Duration; 5]>) -> Self {
        let mut day = Self::default();
        match exit {
            0 => day.passed = 1,
            1 => day.failed = 1,
            130 => {
                day.interrupted = 1;
                return day;
            }
            _ => day.not_run = 1,
        }
        match parts {
            Some(parts) => day.parts = parts,
            None => day.parts_unknown = 1,
        }
        day
    }

    pub(crate) fn add(&mut self, o: &Self) {
        self.passed += o.passed;
        self.failed += o.failed;
        self.not_run += o.not_run;
        self.interrupted += o.interrupted;
        for (sum, part) in self.parts.iter_mut().zip(o.parts) {
            *sum += part;
        }
        self.parts_unknown += o.parts_unknown;
    }
}

/// What one target's day in one worktree adds beside its day total.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TargetSum {
    /// When the day's first run with a commit started, and that commit.
    pub(crate) first: Option<(i64, String)>,
    /// The runs whose processor time is known, and their wall time; the same for the runs that
    /// said how their time split between build and test.
    pub(crate) cpu_runs: u64,
    pub(crate) cpu_wall: Duration,
    pub(crate) phases_runs: u64,
    pub(crate) phases_wall: Duration,
}

impl TargetSum {
    pub(crate) fn add(&mut self, o: &Self) {
        if let Some((ms, commit)) = &o.first
            && self.first.as_ref().is_none_or(|(at, _)| ms < at)
        {
            self.first = Some((*ms, commit.clone()));
        }
        self.cpu_runs += o.cpu_runs;
        self.cpu_wall += o.cpu_wall;
        self.phases_runs += o.phases_runs;
        self.phases_wall += o.phases_wall;
    }
}

/// The started targets of the commands of `source`, each with its day and whether it was a full
/// pass.
pub(crate) fn targets_sql(source: Source) -> String {
    format!(
        "SELECT date({ENDED_S}, 'unixepoch', 'localtime'), c.project, t.kind, t.target,
           c.worktree, c.commit_id, c.started_ms, t.wall_ns,
           t.status = 'passed' AND c.filter IS NULL, t.cpu_ns IS NOT NULL,
           t.phases_reason IS NULL
         FROM {from} JOIN command_target t ON t.command_id = c.id
         WHERE t.wall_ns > 0",
        from = source.commands(),
    )
}

/// Adds the started targets of the commands of `source` to their days. A part of a target's tests
/// is no time to compare a whole run with, so a narrowed run gives no full pass.
pub(super) fn fold_targets(
    conn: &Connection,
    source: Source,
    added: &mut Added,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(&targets_sql(source))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let key: TargetKey = (
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        );
        let commit: Option<String> = row.get(5)?;
        let started_ms: i64 = row.get(6)?;
        let wall = Duration::from_nanos(u64::try_from(row.get::<_, i64>(7)?).unwrap_or(0));
        let (cpu, phases): (bool, bool) = (row.get(9)?, row.get(10)?);
        let one = TargetSum {
            first: commit.map(|commit| (started_ms, commit)),
            cpu_runs: u64::from(cpu),
            cpu_wall: if cpu { wall } else { Duration::ZERO },
            phases_runs: u64::from(phases),
            phases_wall: if phases { wall } else { Duration::ZERO },
        };
        if row.get(8)? {
            let ms = u64::try_from(wall.as_millis()).unwrap_or(u64::MAX);
            *added
                .fulls
                .entry((key.clone(), spread::bucket_of(ms)))
                .or_default() += 1;
        }
        added.targets.entry(key).or_default().add(&one);
    }
    Ok(())
}

pub(super) fn write(tx: &Transaction<'_>, added: &Added) -> rusqlite::Result<()> {
    let int = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    for ((day, project, narrowed), d) in &added.days {
        let [waited, ready, built, tested, finished] = d.parts.map(nanos);
        tx.prepare_cached(
            "INSERT INTO day_command (day, project, narrowed, passed, failed, not_run, interrupted,
               waited_ns, ready_ns, built_ns, tested_ns, finished_ns, parts_unknown)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT (day, project, narrowed) DO UPDATE SET
               passed = passed + excluded.passed, failed = failed + excluded.failed,
               not_run = not_run + excluded.not_run,
               interrupted = interrupted + excluded.interrupted,
               waited_ns = waited_ns + excluded.waited_ns, ready_ns = ready_ns + excluded.ready_ns,
               built_ns = built_ns + excluded.built_ns, tested_ns = tested_ns + excluded.tested_ns,
               finished_ns = finished_ns + excluded.finished_ns,
               parts_unknown = parts_unknown + excluded.parts_unknown",
        )?
        .execute(params![
            day,
            project,
            narrowed,
            int(d.passed),
            int(d.failed),
            int(d.not_run),
            int(d.interrupted),
            waited,
            ready,
            built,
            tested,
            finished,
            int(d.parts_unknown),
        ])?;
    }
    for (((day, project, narrowed), bucket), n) in &added.wholes {
        tx.prepare_cached(
            "INSERT INTO day_whole_spread (day, project, narrowed, bucket, n)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (day, project, narrowed, bucket) DO UPDATE SET n = n + excluded.n",
        )?
        .execute(params![day, project, narrowed, bucket, n])?;
    }
    write_targets(tx, added)
}

fn write_targets(tx: &Transaction<'_>, added: &Added) -> rusqlite::Result<()> {
    let int = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    for ((day, project, kind, target, worktree), t) in &added.targets {
        let (first_ms, first_commit) = t.first.clone().unzip();
        // SQLite works out every new value from the row as it stood, so the two first ones move
        // together.
        tx.prepare_cached(
            "INSERT INTO target_day (day, project, kind, target, worktree, first_ms, first_commit,
               cpu_runs, cpu_wall_ns, phases_runs, phases_wall_ns)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT (day, project, kind, target, worktree) DO UPDATE SET
               first_ms = CASE WHEN excluded.first_ms < coalesce(first_ms, excluded.first_ms + 1)
                 THEN excluded.first_ms ELSE first_ms END,
               first_commit = CASE WHEN excluded.first_ms < coalesce(first_ms, excluded.first_ms + 1)
                 THEN excluded.first_commit ELSE first_commit END,
               cpu_runs = cpu_runs + excluded.cpu_runs,
               cpu_wall_ns = cpu_wall_ns + excluded.cpu_wall_ns,
               phases_runs = phases_runs + excluded.phases_runs,
               phases_wall_ns = phases_wall_ns + excluded.phases_wall_ns",
        )?
        .execute(params![
            day,
            project,
            kind,
            target,
            worktree,
            first_ms,
            first_commit,
            int(t.cpu_runs),
            nanos(t.cpu_wall),
            int(t.phases_runs),
            nanos(t.phases_wall),
        ])?;
    }
    for (((day, project, kind, target, worktree), bucket), n) in &added.fulls {
        tx.prepare_cached(
            "INSERT INTO target_full_spread (day, project, kind, target, worktree, bucket, n)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (day, project, kind, target, worktree, bucket) DO UPDATE SET
               n = n + excluded.n",
        )?
        .execute(params![day, project, kind, target, worktree, bucket, n])?;
    }
    Ok(())
}
