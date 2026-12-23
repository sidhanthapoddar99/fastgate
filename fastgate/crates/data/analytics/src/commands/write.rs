//! Writing one ended command: its run history, its cost, its causes, its day's totals, the
//! suggestions it held and the disk readings, all in one transaction, so two commands that end
//! together never lose a total.

use super::cause::cause_key;
use super::{
    Command, DiskReading, KEEP_DAYS, Measured, NEWEST_FOR_A_PASS, Reused, TargetCost, disk,
    short_id, units, why_ran,
};
use crate::Store;
use crate::insights::{Snapshot, track};
use crate::store::{SHORT_ID_SCHEMA, SUMMARIES_SCHEMA, UNITS_SCHEMA, WAITS_SCHEMA, WHY_RAN_SCHEMA};
use crate::timings::{
    CaseRow, KEEP_RUNS, RunRow, TargetRow, clamp, insert_rows, nanos, pack_older_rows,
};
use rusqlite::types::ToSql;
use rusqlite::{OptionalExtension, Transaction, params, params_from_iter};
use std::time::Duration;

/// Everything one command leaves in the store.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ended<'a> {
    pub runs: &'a [(RunRow, &'a [TargetRow], &'a [CaseRow])],
    pub command: Option<&'a Command>,
    /// The suggestions `command` found at its end, when it looked for them.
    pub held: Option<&'a Snapshot>,
    pub disks: &'a [DiskReading],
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
            follow(tx, command, ended.held)?;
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

/// Counts what `command` held and missed in the history of the project's suggestions.
fn follow(
    tx: &Transaction<'_>,
    command: &Command,
    held: Option<&Snapshot>,
) -> rusqlite::Result<()> {
    let Some(held) = held else {
        return Ok(());
    };
    let refresh = track::Refresh {
        at_ms: held.read_at_ms,
        command: command.id.clone(),
        fastgate: command.fastgate.clone(),
    };
    track::observed(tx, &command.project, &held.suggestions, &refresh)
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
    let day = disk::day_of(tx, ended_ms)?;
    for t in &c.targets {
        insert_target(tx, &c.id, t, known)?;
        // One that never started cost nothing, and is no run to count.
        if !t.wall.is_zero() {
            add_target(tx, &day, c, t)?;
        }
    }
    insert_reused(tx, &day, c)?;
    units::insert(tx, c, known)?;
    insert_failures(tx, c, ended_ms)?;
    if known >= SUMMARIES_SCHEMA {
        super::sums::add_queued(tx)?;
    }
    prune(tx, &day)
}

fn insert_row(tx: &Transaction<'_>, c: &Command, known: u32) -> rusqlite::Result<()> {
    let parts = c.parts.as_ref().ok();
    let part = |f: fn(&super::Parts) -> Duration| parts.map(|p| nanos(f(p)));
    let (starter, agent, session) = c.started_by.parts();
    let short_id = c.short_id.clone().unwrap_or_else(|| c.made_short_id());
    let mut newest = String::new();
    let mut new_cells: Vec<&dyn ToSql> = Vec::new();
    if known >= SHORT_ID_SCHEMA {
        newest.push_str(", short_id, report");
        new_cells.extend([&short_id as &dyn ToSql, &c.report]);
    }
    if known >= UNITS_SCHEMA {
        newest.push_str(", uncommitted");
        new_cells.push(&c.uncommitted);
    }
    let cells = params![
        c.id,
        c.project,
        c.started_ms,
        c.command,
        c.worktree,
        c.commit,
        c.fastgate,
        c.exit,
        nanos(c.whole),
        part(|p| p.waited),
        part(|p| p.ready),
        part(|p| p.built),
        part(|p| p.tested),
        part(|p| p.finished),
        reason(&c.parts),
        c.filter,
        c.wait_reason,
        c.args_text(),
        c.wait_kind,
        c.edited,
        c.grant_bytes.map(clamp),
        c.saved_ms,
        starter,
        agent,
        session,
        c.grant_threads,
    ];
    let marks = vec!["?"; cells.len() + new_cells.len()].join(", ");
    let sql = format!(
        "INSERT INTO command_run (id, project, started_ms, command, worktree, commit_id, fastgate,
           exit, whole_ns, waited_ns, ready_ns, built_ns, tested_ns, finished_ns, parts_reason,
           filter, wait_reason, args, wait_kind, edited, grant_bytes, saved_ms, started_by, agent,
           agent_session, grant_threads{newest})
         VALUES ({marks})"
    );
    tx.prepare_cached(&sql)?
        .execute(params_from_iter(cells.iter().chain(&new_cells)))?;
    Ok(())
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
    let (others, broker) = (t.waits.others.map(nanos), t.waits.broker.map(nanos));
    let (why, changed, name) = why_ran::cells(t.why_ran.as_ref());
    let mut newest = String::new();
    let mut new_cells: Vec<&dyn ToSql> = Vec::new();
    if known >= WAITS_SCHEMA {
        newest.push_str(", others_wait_ns, broker_wait_ns");
        new_cells.extend([&others as &dyn ToSql, &broker]);
    }
    if known >= WHY_RAN_SCHEMA {
        newest.push_str(", why_ran, ran_changed, ran_name");
        new_cells.extend([&why as &dyn ToSql, &changed, &name]);
    }
    let cells = params![
        id,
        t.target,
        t.status,
        nanos(t.wall),
        writes.map(|(bytes, _)| clamp(*bytes)),
        writes.map(|(_, source)| source),
        reason(&t.writes),
        busy.map(|b| nanos(b.cpu)),
        busy.and_then(|b| b.waiting).map(nanos),
        reason(&t.cpu),
        phases.and_then(|p| p.build).map(nanos),
        phases.and_then(|p| p.test).map(nanos),
        phases.and_then(|p| p.lock_wait).map(nanos),
        reason(&t.phases),
        t.placement.as_ref().map(|(name, _)| name),
        t.placement.as_ref().and_then(|(_, why)| why.as_ref()),
        t.peak_bytes.map(clamp),
        t.log,
        t.kind,
        t.span.map(|(start, _)| nanos(start)),
        t.span.map(|(_, end)| nanos(end)),
        t.cases.map(|c| c.passed),
        t.cases.map(|c| c.failed),
        t.cases.map(|c| c.skipped),
        t.cases.map(|c| c.not_run),
        t.average_bytes.map(clamp),
        t.cases.and_then(|c| c.overlap),
    ];
    let marks = vec!["?"; cells.len() + new_cells.len()].join(", ");
    let sql = format!(
        "INSERT INTO command_target (command_id, target, status, wall_ns, write_bytes,
           write_source, write_reason, cpu_ns, waiting_ns, cpu_reason, build_ns, test_ns,
           lock_wait_ns, phases_reason, placement, placement_reason, peak_bytes, log, kind,
           start_ns, end_ns, passed, failed, skipped, not_run, average_bytes, overlap{newest})
         VALUES ({marks})"
    );
    tx.prepare_cached(&sql)?
        .execute(params_from_iter(cells.iter().chain(&new_cells)))?;
    Ok(())
}

fn reason<T>(measured: &Measured<T>) -> Option<&String> {
    measured.as_ref().err()
}

/// What one target adds to its day.
#[derive(Default)]
struct Added {
    runs: u32,
    failed: bool,
    reused: u32,
    wall_ns: i64,
    saved_ns: Option<i64>,
    write_bytes: Option<i64>,
    cpu_ns: Option<i64>,
    /// Its time building and its time testing.
    phases_ns: Option<(i64, i64)>,
}

fn add_target(
    tx: &Transaction<'_>,
    day: &str,
    c: &Command,
    t: &TargetCost,
) -> rusqlite::Result<()> {
    let added = Added {
        runs: 1,
        failed: t.status == crate::outcome::FAILED,
        wall_ns: nanos(t.wall),
        write_bytes: t.writes.as_ref().ok().map(|(bytes, _)| clamp(*bytes)),
        cpu_ns: t.cpu.as_ref().ok().map(|b| nanos(b.cpu)),
        phases_ns: t.phases.as_ref().ok().map(|p| {
            let ns = |phase: Option<Duration>| phase.map_or(0, nanos);
            (ns(p.build), ns(p.test))
        }),
        ..Added::default()
    };
    add_total(tx, (day, c, &t.kind, &t.target), &added)
}

fn add_total(
    tx: &Transaction<'_>,
    (day, c, kind, target): (&str, &Command, &str, &str),
    a: &Added,
) -> rusqlite::Result<()> {
    // Only a target that ran can have an unmeasured number; a reused one wrote nothing to measure.
    let unknown = |missing: bool| a.runs > 0 && missing;
    tx.prepare_cached(
        "INSERT INTO day_total (day, project, target, worktree, runs, failed, reused, wall_ns,
           saved_ns, write_bytes, write_unknown, cpu_ns, cpu_unknown, kind, build_ns, test_ns,
           phases_unknown, saved_unknown)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT (day, project, kind, target, worktree) DO UPDATE SET
           runs = runs + excluded.runs, failed = failed + excluded.failed,
           reused = reused + excluded.reused, wall_ns = wall_ns + excluded.wall_ns,
           saved_ns = saved_ns + excluded.saved_ns,
           saved_unknown = saved_unknown + excluded.saved_unknown,
           write_bytes = write_bytes + excluded.write_bytes,
           write_unknown = write_unknown + excluded.write_unknown,
           cpu_ns = cpu_ns + excluded.cpu_ns, cpu_unknown = cpu_unknown + excluded.cpu_unknown,
           build_ns = build_ns + excluded.build_ns, test_ns = test_ns + excluded.test_ns,
           phases_unknown = phases_unknown + excluded.phases_unknown",
    )?
    .execute(params![
        day,
        c.project,
        target,
        c.worktree,
        a.runs,
        a.failed,
        a.reused,
        a.wall_ns,
        a.saved_ns.unwrap_or(0),
        a.write_bytes.unwrap_or(0),
        unknown(a.write_bytes.is_none()),
        a.cpu_ns.unwrap_or(0),
        unknown(a.cpu_ns.is_none()),
        kind,
        a.phases_ns.map_or(0, |(build, _)| build),
        a.phases_ns.map_or(0, |(_, test)| test),
        unknown(a.phases_ns.is_none()),
        a.reused > 0 && a.saved_ns.is_none(),
    ])?;
    Ok(())
}

/// A reused pass saved the time of the run that earned it.
fn insert_reused(tx: &Transaction<'_>, day: &str, c: &Command) -> rusqlite::Result<()> {
    for r in &c.reused {
        let saved = earned(tx, c, r)?;
        tx.prepare_cached(
            "INSERT INTO command_reused (command_id, target, origin, saved_ns)
             VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![c.id, r.target, r.origin, saved])?;
        let added = Added {
            reused: 1,
            saved_ns: saved,
            ..Added::default()
        };
        add_total(tx, (day, c, "test", &r.target), &added)?;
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

/// Keeps the newest [`KEEP_DAYS`] days up to `today` that have commands, and as many after it.
///
/// The days are counted, never measured from a date, because a computer's clock can be wrong. A
/// day after today was written while the clock was ahead, or the clock is behind now and the day
/// is a true one. The two sides are counted apart, so neither takes room from the other, and a
/// computer that was off for months still has what it had.
fn prune(tx: &Transaction<'_>, today: &str) -> rusqlite::Result<()> {
    let new = tx
        .prepare_cached("INSERT OR IGNORE INTO command_day (day) VALUES (?1)")?
        .execute([today])?;
    if new == 0 {
        return Ok(());
    }
    let dropped: Vec<String> = tx
        .prepare_cached(
            "DELETE FROM command_day WHERE day NOT IN (
               SELECT day FROM (SELECT day FROM command_day WHERE day <= ?1
                 ORDER BY day DESC LIMIT ?2)
               UNION ALL
               SELECT day FROM (SELECT day FROM command_day WHERE day > ?1
                 ORDER BY day DESC LIMIT ?2))
             RETURNING day",
        )?
        .query_map(params![today, KEEP_DAYS], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if dropped.is_empty() {
        return Ok(());
    }
    for day in &dropped {
        tx.execute("DELETE FROM day_total WHERE day = ?1", [day])?;
        tx.execute(
            "DELETE FROM command_run WHERE started_ms >= 1000 * unixepoch(?1, 'utc')
               AND started_ms < 1000 * unixepoch(?1, '+1 day', 'utc')",
            [day],
        )?;
    }
    // A command kept under another time zone can lie just before the day it was counted in.
    tx.execute(
        "DELETE FROM command_run WHERE started_ms <
           (SELECT 1000 * unixepoch(min(day), '-1 day', 'utc') FROM command_day)",
        [],
    )?;
    tx.execute(
        "DELETE FROM failure_cause WHERE NOT EXISTS (
           SELECT 1 FROM command_failure f
           WHERE f.cause_key = failure_cause.cause_key AND f.project = failure_cause.project)",
        [],
    )?;
    Ok(())
}
