//! Each local day of one target in one worktree, narrowed runs apart: what Speed and the day
//! lists read.

use super::command::ENDED_S;
use super::{Added, Known, Source, spread, written};
use crate::store::WRITTEN_SCHEMA;
use crate::timings::nanos;
use rusqlite::{Connection, Row, Transaction, params};
use std::time::Duration;

/// A day, a project, a kind, a target, a worktree, and whether its runs were narrowed.
pub(crate) type TargetKey = (String, String, String, String, String, bool);

/// One target's day in one worktree. A sum leaves out the runs its `_unknown` counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TargetSum {
    /// When the day's first run with a commit started, and that commit.
    pub(crate) first: Option<(i64, String)>,
    pub(crate) runs: u64,
    pub(crate) failed: u64,
    pub(crate) reused: u64,
    pub(crate) wall: Duration,
    /// What the reused passes saved, and how many of them could not say.
    pub(crate) saved: Duration,
    pub(crate) saved_unknown: u64,
    pub(crate) write_bytes: u64,
    pub(crate) write_unknown: u64,
    /// What its compilers wrote to memory, and what its reused passes would have written.
    pub(crate) ram: Known,
    pub(crate) kept_off: Known,
    pub(crate) cpu: Duration,
    pub(crate) cpu_unknown: u64,
    /// The wall time of the runs whose processor time is in `cpu`.
    pub(crate) cpu_wall: Duration,
    pub(crate) build: Duration,
    pub(crate) test: Duration,
    pub(crate) phases_unknown: u64,
    /// The wall time of the runs whose build and test time are in `build` and `test`.
    pub(crate) phases_wall: Duration,
}

impl TargetSum {
    pub(crate) fn add(&mut self, o: &Self) {
        if let Some((ms, commit)) = &o.first
            && self.first.as_ref().is_none_or(|(at, _)| ms < at)
        {
            self.first = Some((*ms, commit.clone()));
        }
        self.runs += o.runs;
        self.failed += o.failed;
        self.reused += o.reused;
        self.wall += o.wall;
        self.saved += o.saved;
        self.saved_unknown += o.saved_unknown;
        self.write_bytes += o.write_bytes;
        self.write_unknown += o.write_unknown;
        self.ram.add(o.ram);
        self.kept_off.add(o.kept_off);
        self.cpu += o.cpu;
        self.cpu_unknown += o.cpu_unknown;
        self.cpu_wall += o.cpu_wall;
        self.build += o.build;
        self.test += o.test;
        self.phases_unknown += o.phases_unknown;
        self.phases_wall += o.phases_wall;
    }

    /// One started run of a target, from a row of [`targets_sql`] at column 6 on.
    fn run(row: &Row<'_>) -> rusqlite::Result<Self> {
        let time = |at: usize| {
            let ns: Option<i64> = row.get(at)?;
            Ok::<_, rusqlite::Error>(
                ns.map(|ns| Duration::from_nanos(u64::try_from(ns).unwrap_or(0))),
            )
        };
        let commit: Option<String> = row.get(6)?;
        let wall = time(8)?.unwrap_or_default();
        let (write, cpu): (Option<i64>, _) = (row.get(11)?, time(12)?);
        let phases: bool = row.get(13)?;
        let split = |at: usize| match phases {
            true => time(at).map(Option::unwrap_or_default),
            false => Ok(Duration::ZERO),
        };
        Ok(Self {
            first: commit
                .map(|commit| row.get(7).map(|ms| (ms, commit)))
                .transpose()?,
            runs: 1,
            failed: u64::from(row.get::<_, bool>(9)?),
            wall,
            write_bytes: write.map_or(0, |b| u64::try_from(b).unwrap_or(0)),
            write_unknown: u64::from(write.is_none()),
            ram: Known::one(row.get(16)?),
            cpu: cpu.unwrap_or_default(),
            cpu_unknown: u64::from(cpu.is_none()),
            cpu_wall: if cpu.is_some() { wall } else { Duration::ZERO },
            build: split(14)?,
            test: split(15)?,
            phases_unknown: u64::from(!phases),
            phases_wall: if phases { wall } else { Duration::ZERO },
            ..Self::default()
        })
    }
}

/// The started targets of the commands of `source`: the key in columns 0 to 5, then the commit,
/// the start, the wall time, whether it failed, whether it was a full pass, the bytes written,
/// the processor time, whether the phases were read, the build and test time, and what
/// [`written::skipped`] reads.
pub(crate) fn targets_sql(source: Source) -> String {
    format!(
        "SELECT date({ENDED_S}, 'unixepoch', 'localtime'), c.project, t.kind, t.target,
           c.worktree, c.filter IS NOT NULL, c.commit_id, c.started_ms, t.wall_ns,
           t.status = 'failed', t.status = 'passed' AND c.filter IS NULL, t.write_bytes,
           t.cpu_ns, t.phases_reason IS NULL, t.build_ns, t.test_ns, {ram}, t.placement, {skipped}
         FROM {from} JOIN command_target t ON t.command_id = c.id
         WHERE t.wall_ns > 0",
        from = source.commands(),
        ram = source.column("t.ram_bytes", WRITTEN_SCHEMA),
        skipped = source.column("t.ram_skipped", WRITTEN_SCHEMA),
    )
}

/// The reused passes of the commands of `source`: each counts as a test target of its command's
/// day and worktree that ran nothing.
fn reused_sql(source: Source) -> String {
    format!(
        "SELECT date({ENDED_S}, 'unixepoch', 'localtime'), c.project, 'test', r.target,
           c.worktree, c.filter IS NOT NULL, r.saved_ns, {bytes}
         FROM {from} JOIN command_reused r ON r.command_id = c.id",
        from = source.commands(),
        bytes = source.column("r.saved_bytes", WRITTEN_SCHEMA),
    )
}

fn key(row: &Row<'_>) -> rusqlite::Result<TargetKey> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

/// Adds the started targets and the reused passes of the commands of `source` to their days. A
/// part of a target's tests is no time to compare a whole run with, so a narrowed run gives no
/// full pass.
pub(super) fn fold(conn: &Connection, source: Source, added: &mut Added) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(&targets_sql(source))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let (key, run) = (key(row)?, TargetSum::run(row)?);
        if row.get(10)? {
            let ms = u64::try_from(run.wall.as_millis()).unwrap_or(u64::MAX);
            *added
                .fulls
                .entry((key.clone(), spread::bucket_of(ms)))
                .or_default() += 1;
        }
        if let Some(skipped) = written::skipped(row, 16)? {
            let build = (key.0.clone(), key.1.clone(), skipped);
            *added.builds.entry(build).or_default() += 1;
        }
        added.targets.entry(key).or_default().add(&run);
    }
    let mut statement = conn.prepare_cached(&reused_sql(source))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let saved: Option<i64> = row.get(6)?;
        let one = TargetSum {
            reused: 1,
            saved: Duration::from_nanos(saved.map_or(0, |ns| u64::try_from(ns).unwrap_or(0))),
            saved_unknown: u64::from(saved.is_none()),
            kept_off: Known::one(row.get(7)?),
            ..TargetSum::default()
        };
        added.targets.entry(key(row)?).or_default().add(&one);
    }
    Ok(())
}

pub(super) fn write(tx: &Transaction<'_>, added: &Added) -> rusqlite::Result<()> {
    let int = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    for ((day, project, kind, target, worktree, narrowed), t) in &added.targets {
        let (first_ms, first_commit) = t.first.clone().unzip();
        // SQLite works out every new value from the row as it stood, so the two first ones move
        // together.
        tx.prepare_cached(
            "INSERT INTO target_day (day, project, kind, target, worktree, narrowed, first_ms,
               first_commit, runs, failed, reused, wall_ns, saved_ns, saved_unknown, write_bytes,
               write_unknown, cpu_ns, cpu_unknown, cpu_wall_ns, build_ns, test_ns, phases_unknown,
               phases_wall_ns)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
               ?18, ?19, ?20, ?21, ?22, ?23)
             ON CONFLICT (day, project, kind, target, worktree, narrowed) DO UPDATE SET
               first_ms = CASE WHEN excluded.first_ms < coalesce(first_ms, excluded.first_ms + 1)
                 THEN excluded.first_ms ELSE first_ms END,
               first_commit = CASE WHEN excluded.first_ms < coalesce(first_ms, excluded.first_ms + 1)
                 THEN excluded.first_commit ELSE first_commit END,
               runs = runs + excluded.runs, failed = failed + excluded.failed,
               reused = reused + excluded.reused, wall_ns = wall_ns + excluded.wall_ns,
               saved_ns = saved_ns + excluded.saved_ns,
               saved_unknown = saved_unknown + excluded.saved_unknown,
               write_bytes = write_bytes + excluded.write_bytes,
               write_unknown = write_unknown + excluded.write_unknown,
               cpu_ns = cpu_ns + excluded.cpu_ns, cpu_unknown = cpu_unknown + excluded.cpu_unknown,
               cpu_wall_ns = cpu_wall_ns + excluded.cpu_wall_ns,
               build_ns = build_ns + excluded.build_ns, test_ns = test_ns + excluded.test_ns,
               phases_unknown = phases_unknown + excluded.phases_unknown,
               phases_wall_ns = phases_wall_ns + excluded.phases_wall_ns",
        )?
        .execute(params![
            day,
            project,
            kind,
            target,
            worktree,
            narrowed,
            first_ms,
            first_commit,
            int(t.runs),
            int(t.failed),
            int(t.reused),
            nanos(t.wall),
            nanos(t.saved),
            int(t.saved_unknown),
            int(t.write_bytes),
            int(t.write_unknown),
            nanos(t.cpu),
            int(t.cpu_unknown),
            nanos(t.cpu_wall),
            nanos(t.build),
            nanos(t.test),
            int(t.phases_unknown),
            nanos(t.phases_wall),
        ])?;
    }
    for (((day, project, kind, target, worktree, _), bucket), n) in &added.fulls {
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
