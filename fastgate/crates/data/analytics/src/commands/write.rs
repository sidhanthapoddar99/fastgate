//! Writing one ended command: its run history, its cost, its causes, its record and the disk
//! readings, all in one transaction, so two commands that end together never lose a total.

use super::cause::cause_key;
use super::records::{self, Listed, Records};
use super::{
    Command, DiskReading, Measured, NEWEST_FOR_A_PASS, Reused, TargetCost, columns, disk, short_id,
    units, would_write,
};
use crate::Store;
use crate::insights::track::{self, Refresh, Warned};
use crate::store::{IGNORED_SCHEMA, SHORT_ID_SCHEMA, SUMMARIES_SCHEMA, WRITTEN_SCHEMA};
use crate::timings::{
    CaseRow, KEEP_RUNS, RunRow, TargetRow, clamp, insert_rows, nanos, pack_older_rows,
};
use rusqlite::types::ToSql;
use rusqlite::{OptionalExtension, Transaction, params};
use std::time::Duration;

/// Everything one command leaves in the store.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ended<'a> {
    pub runs: &'a [(RunRow, &'a [TargetRow], &'a [CaseRow])],
    pub command: Option<&'a Command>,
    /// Daily recipe totals for this command.
    pub recipe_cache: RecipeTotals,
    /// What `command` leaves beside its costs.
    pub records: Option<&'a Records>,
    /// The cases of the targets of these runs.
    pub listed: &'a [Listed],
    pub disks: &'a [DiskReading],
    /// The warnings that `command` gave.
    pub warned: Option<&'a Warned>,
}

/// Writes `ended` in one transaction. A run or command with no start after 1970 is refused first.
pub fn record_ended(store: &mut Store, ended: Ended<'_>) -> fastgate_diag::Result<()> {
    let starts = ended
        .runs
        .iter()
        .map(|(run, ..)| (&run.id, run.started_ms))
        .chain(ended.command.map(|c| (&c.id, c.started_ms)));
    for (id, started_ms) in starts {
        if started_ms <= 0 {
            return Err(crate::timings::no_start_time(id));
        }
    }
    let known = store.known();
    store.batch(|tx| {
        for (run, targets, cases) in ended.runs {
            insert_rows(tx, run, targets, cases, KEEP_RUNS)?;
        }
        if let Some(command) = ended.command {
            insert_command(tx, command, known)?;
            if known >= crate::store::RECIPE_CACHE_SCHEMA {
                ended.recipe_cache.add(tx, command)?;
            }
            if let Some(kept) = ended.records {
                records::insert(tx, command, kept, known)?;
            }
            if let Some(warned) = ended.warned.filter(|_| known >= IGNORED_SCHEMA) {
                track::said(tx, &command.project, warned, &Refresh::of(command))?;
            }
        }
        for listed in ended.listed {
            records::insert_cases(tx, listed, known)?;
        }
        for reading in ended.disks {
            disk::add(tx, reading)?;
        }
        Ok(())
    })?;
    // A command that ran no test ends soon, so only a run takes a turn at the older rows.
    if !ended.runs.is_empty() {
        store.tidy(pack_older_rows);
    }
    Ok(())
}

/// Keeps `c` in a store whose last step is `known` and adds it with every other queued command to
/// the summaries.
pub(crate) fn insert_command(
    tx: &Transaction<'_>,
    c: &Command,
    known: u32,
) -> rusqlite::Result<()> {
    insert_row(tx, c, known)?;
    if known >= SHORT_ID_SCHEMA {
        short_id::fill(tx, short_id::AT_ONCE)?;
    }
    let ended_ms = c
        .started_ms
        .saturating_add(i64::try_from(c.whole.as_millis()).unwrap_or(i64::MAX));
    for t in &c.targets {
        insert_target(tx, &c.id, t, known)?;
    }
    insert_reused(tx, c, known)?;
    units::insert(tx, c, known)?;
    insert_failures(tx, c, ended_ms)?;
    if known >= SUMMARIES_SCHEMA {
        super::sums::add_queued(tx, known)?;
    }
    // The days that the clean-up counts.
    tx.prepare_cached("INSERT OR IGNORE INTO command_day (day) VALUES (?1)")?
        .execute([disk::day_of(tx, ended_ms)?])?;
    Ok(())
}

fn insert_row(tx: &Transaction<'_>, c: &Command, known: u32) -> rusqlite::Result<()> {
    let parts = c.parts.as_ref().ok();
    let part = |f: fn(&super::Parts) -> Duration| parts.map(|p| nanos(f(p)));
    let own: &[(&str, &dyn ToSql)] = &[
        ("id", &c.id),
        ("project", &c.project),
        ("started_ms", &c.started_ms),
        ("command", &c.command),
        ("worktree", &c.worktree),
        ("commit_id", &c.commit),
        ("fastgate", &c.fastgate),
        ("exit", &c.exit),
        ("whole_ns", &nanos(c.whole)),
        ("waited_ns", &part(|p| p.waited)),
        ("ready_ns", &part(|p| p.ready)),
        ("built_ns", &part(|p| p.built)),
        ("tested_ns", &part(|p| p.tested)),
        ("finished_ns", &part(|p| p.finished)),
        ("parts_reason", &reason(&c.parts)),
        ("filter", &c.filter),
        ("wait_reason", &c.wait_reason),
    ];
    columns::insert(tx, ("command_run", own), (columns::OF_RUN, c), known)
}

fn insert_target(
    tx: &Transaction<'_>,
    id: &str,
    t: &TargetCost,
    known: u32,
) -> rusqlite::Result<()> {
    let writes = t.writes.as_ref().ok();
    let busy = t.cpu.as_ref().ok();
    let phases = t.phases.as_ref().ok();
    let count = |f: fn(&super::Cases) -> u32| t.cases.as_ref().map(f);
    let own: &[(&str, &dyn ToSql)] = &[
        ("command_id", &id),
        ("target", &t.target),
        ("status", &t.status),
        ("wall_ns", &nanos(t.wall)),
        ("write_bytes", &writes.map(|(bytes, _)| clamp(*bytes))),
        ("write_source", &writes.map(|(_, source)| source)),
        ("write_reason", &reason(&t.writes)),
        ("cpu_ns", &busy.map(|b| nanos(b.cpu))),
        ("waiting_ns", &busy.and_then(|b| b.waiting).map(nanos)),
        ("cpu_reason", &reason(&t.cpu)),
        ("build_ns", &phases.and_then(|p| p.build).map(nanos)),
        ("test_ns", &phases.and_then(|p| p.test).map(nanos)),
        ("lock_wait_ns", &phases.and_then(|p| p.lock_wait).map(nanos)),
        ("phases_reason", &reason(&t.phases)),
        ("placement", &t.placement.as_ref().map(|(name, _)| name)),
        (
            "placement_reason",
            &t.placement.as_ref().and_then(|(_, why)| why.as_ref()),
        ),
        ("peak_bytes", &t.peak_bytes.map(clamp)),
        ("log", &t.log),
        ("kind", &t.kind),
        ("start_ns", &t.span.map(|(start, _)| nanos(start))),
        ("end_ns", &t.span.map(|(_, end)| nanos(end))),
        ("passed", &count(|c| c.passed)),
        ("failed", &count(|c| c.failed)),
        ("skipped", &count(|c| c.skipped)),
        ("not_run", &count(|c| c.not_run)),
    ];
    columns::insert(tx, ("command_target", own), (columns::OF_TARGET, t), known)
}

fn reason<T>(measured: &Measured<T>) -> Option<&String> {
    measured.as_ref().err()
}

/// A reused pass saved the time of the run that earned it, and what its target writes as a rule.
fn insert_reused(tx: &Transaction<'_>, c: &Command, known: u32) -> rusqlite::Result<()> {
    let would_write = match known >= WRITTEN_SCHEMA {
        true => would_write::of(tx, c)?,
        false => Default::default(),
    };
    for r in &c.reused {
        let saved = earned(tx, c, r)?;
        let own: &[(&str, &dyn ToSql)] = &[
            ("command_id", &c.id),
            ("target", &r.target),
            ("origin", &r.origin),
            ("saved_ns", &saved),
        ];
        let r = Reused {
            saved_bytes: would_write.get(&r.target).copied(),
            ..r.clone()
        };
        columns::insert(tx, ("command_reused", own), (columns::OF_REUSED, &r), known)?;
    }
    Ok(())
}

/// The newest whole pass of target `?2` among the newest `?3` commands of project `?1`. CROSS JOIN
/// keeps SQLite walking back from the newest command, where a pass is soon found, and the limit
/// keeps a target that seldom passes from walking every command the store keeps.
const EARNED_SQL: &str = "SELECT t.wall_ns
   FROM (SELECT id, started_ms, filter FROM command_run WHERE project = ?1
         ORDER BY started_ms DESC LIMIT ?3) c
     CROSS JOIN command_target t
   WHERE t.command_id = c.id AND t.kind = 'test' AND t.target = ?2 AND t.status = 'passed'
     AND c.filter IS NULL
   ORDER BY c.started_ms DESC LIMIT 1";

/// How long the run that earned `r` took. A run of several targets names each by a private ID the
/// history does not hold, and the history drops old runs; then the target's newest whole pass
/// stands in for it. `None` without one among the project's newest commands, and what the pass
/// saved is then unknown. So is what a command saved that chose some of the cases, unless the run
/// chose the same ones, because the whole target says nothing of how long they take.
fn earned(tx: &Transaction<'_>, c: &Command, r: &Reused) -> rusqlite::Result<Option<i64>> {
    let named = tx
        .prepare_cached(
            "SELECT t.wall_ns FROM target_run t JOIN run r ON r.id = t.run_id
             WHERE t.run_id = ?1 AND t.target = ?2 AND (?3 IS NULL OR r.filter = ?3)",
        )?
        .query_row(params![r.origin, r.target, c.filter], |row| row.get(0))
        .optional()?;
    if named.is_some() || c.filter.is_some() {
        return Ok(named);
    }
    tx.prepare_cached(EARNED_SQL)?
        .query_row(params![c.project, r.target, NEWEST_FOR_A_PASS], |row| {
            row.get(0)
        })
        .optional()
}

fn insert_failures(tx: &Transaction<'_>, c: &Command, ended_ms: i64) -> rusqlite::Result<()> {
    for f in &c.failures {
        let key = cause_key(&f.cause, &c.worktree);
        tx.prepare_cached(
            "INSERT INTO failure_cause (project, cause_key, target, location, cause, first_ms, last_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
             ON CONFLICT (project, cause_key) DO UPDATE SET location = excluded.location,
               cause = excluded.cause, first_ms = min(first_ms, excluded.first_ms),
               last_ms = max(last_ms, excluded.last_ms)",
        )?
        .execute(params![
            c.project,
            key,
            f.cause.target,
            f.cause.location,
            f.cause.lines.join("\n"),
            ended_ms,
        ])?;
        tx.prepare_cached(
            "INSERT OR IGNORE INTO command_failure
               (command_id, target, case_id, cause_key, why, same_cause, rerun, log, status,
                same_cases)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?
        .execute(params![
            c.id,
            f.cause.target,
            f.case_id,
            key,
            f.why,
            f.same_cause,
            f.rerun,
            f.log,
            f.status,
            f.same_cases.join("\n"),
        ])?;
    }
    Ok(())
}

/// One count per requested folder. No estimate of disk writes or credit for reuse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecipeTotals {
    pub in_ram: u64,
    pub on_disk: u64,
    pub ram_bytes: u64,
    pub unknown: u64,
}

impl RecipeTotals {
    fn add(self, tx: &Transaction<'_>, c: &Command) -> rusqlite::Result<()> {
        if self.in_ram == 0 && self.on_disk == 0 {
            return Ok(());
        }
        let ended = c
            .started_ms
            .saturating_add(i64::try_from(c.whole.as_millis()).unwrap_or(i64::MAX));
        tx.prepare_cached(
            "INSERT INTO recipe_cache_day (day, project, in_ram, on_disk, ram_bytes, unknown)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (day, project) DO UPDATE SET
                in_ram = in_ram + excluded.in_ram, on_disk = on_disk + excluded.on_disk,
                ram_bytes = ram_bytes + excluded.ram_bytes, unknown = unknown + excluded.unknown",
        )?
        .execute(params![
            disk::day_of(tx, ended)?,
            c.project,
            clamp(self.in_ram),
            clamp(self.on_disk),
            clamp(self.ram_bytes),
            clamp(self.unknown)
        ])?;
        Ok(())
    }
}
