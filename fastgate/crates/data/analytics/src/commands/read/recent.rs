//! The newest commands, whole.

use super::Listing;
use super::window::list;
use super::{duration, lines, measured, parts, unsigned};
use crate::commands::records::fill_graphs;
use crate::commands::{
    Busy, Cases, Cause, Command, Failed, Held, Phases, Reused, TargetCost, Waits,
};
use crate::commands::{columns, units};
use fastgate_base::starter::Starter;
use rusqlite::{Connection, Row, params};

/// The commands `listing` names that started before `before_ms`, in a store at schema `written`.
/// The project is asked of the store, so other projects' newer commands never take its room.
pub(super) fn recent(
    conn: &Connection,
    written: u32,
    listing: Listing<'_>,
    before_ms: i64,
) -> rusqlite::Result<Vec<Command>> {
    if listing.limit == 0
        || listing
            .project
            .is_some_and(|p| listing.without.iter().any(|w| w == p))
    {
        return Ok(Vec::new());
    }
    let filter = match listing.project {
        Some(_) => "c.project = ?3 AND c.started_ms < ?2 AND ?4 IS NOT NULL",
        None if listing.without.is_empty() => "c.started_ms < ?2 AND ?3 IS NULL AND ?4 = '[]'",
        None => {
            "c.started_ms < ?2 AND ?3 IS NULL AND c.project NOT IN (SELECT value FROM json_each(?4))"
        }
    };
    let mut statement = conn.prepare(&format!(
        "SELECT {} FROM command_run c WHERE {filter} ORDER BY c.started_ms DESC, c.id DESC LIMIT ?1",
        columns(written)
    ))?;
    let limit = i64::try_from(listing.limit).unwrap_or(i64::MAX);
    let out = statement
        .query_map(
            params![limit, before_ms, listing.project, list(listing.without)],
            command,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    listed(conn, written, out)
}

/// `commands` whole, each with what its targets needed, as a list shows them.
pub(super) fn listed(
    conn: &Connection,
    written: u32,
    commands: Vec<Command>,
) -> rusqlite::Result<Vec<Command>> {
    let mut commands = whole(conn, written, commands)?;
    fill_graphs(conn, written, &mut commands)?;
    Ok(commands)
}

/// How many columns of its own [`columns`] reads before the newer ones.
const OF_RUN: usize = 17;
/// The same for the columns of a target.
const OF_TARGET: usize = 24;

/// The columns [`command`] reads, of `command_run c` in a store at schema `written`.
pub(in crate::commands) fn columns(written: u32) -> String {
    let newer = columns::select(columns::OF_RUN, "c.", written);
    format!(
        "c.id, c.project, c.started_ms, c.command, c.worktree, c.commit_id, c.filter, c.fastgate,
         c.exit, c.whole_ns, c.waited_ns, c.ready_ns, c.built_ns, c.tested_ns, c.finished_ns,
         c.parts_reason, c.wait_reason{newer}"
    )
}

/// `commands` with their targets, reuses and failures.
pub(in crate::commands) fn whole(
    conn: &Connection,
    written: u32,
    mut commands: Vec<Command>,
) -> rusqlite::Result<Vec<Command>> {
    let newer = columns::select(columns::OF_TARGET, "", written);
    let mut targets = conn.prepare_cached(&format!(
        "SELECT kind, target, status, start_ns, end_ns, wall_ns, write_bytes, write_source,
           write_reason, cpu_ns, waiting_ns, cpu_reason, build_ns, test_ns, lock_wait_ns,
           phases_reason, placement, placement_reason, peak_bytes, log, passed, failed, skipped,
           not_run{newer}
         FROM command_target WHERE command_id = ?1 ORDER BY start_ns, target"
    ))?;
    let newer = columns::select(columns::OF_REUSED, "", written);
    let mut reused = conn.prepare_cached(&format!(
        "SELECT target, origin, saved_ns{newer} FROM command_reused
         WHERE command_id = ?1 ORDER BY target"
    ))?;
    let mut failures = conn.prepare_cached(
        "SELECT f.target, f.case_id, f.status, f.why, f.same_cause, f.same_cases, f.rerun, f.log,
           c.location, c.cause
         FROM command_failure f LEFT JOIN failure_cause c
           ON c.project = ?2 AND c.cause_key = f.cause_key
         WHERE f.command_id = ?1 ORDER BY f.rowid",
    )?;
    for command in &mut commands {
        command.targets = targets
            .query_map([&command.id], target)?
            .collect::<Result<_, _>>()?;
        command.reused = reused
            .query_map([&command.id], pass)?
            .collect::<Result<_, _>>()?;
        command.failures = failures
            .query_map([&command.id, &command.project], failure)?
            .collect::<Result<_, _>>()?;
    }
    units::fill(conn, written, &mut commands)?;
    Ok(commands)
}

pub(in crate::commands) fn command(row: &Row<'_>) -> rusqlite::Result<Command> {
    let mut command = Command {
        id: row.get(0)?,
        short_id: None,
        project: row.get(1)?,
        started_ms: row.get(2)?,
        saved_ms: None,
        uncommitted: None,
        command: row.get(3)?,
        worktree: row.get(4)?,
        commit: row.get(5)?,
        filter: row.get(6)?,
        fastgate: row.get(7)?,
        report: None,
        exit: row.get(8)?,
        whole: duration(row, 9)?.unwrap_or_default(),
        parts: measured(parts(row, 10)?, row.get(15)?),
        wait_reason: row.get(16)?,
        args: None,
        started_by: Starter::default(),
        wait_kind: None,
        edited: None,
        grant_bytes: None,
        grant_threads: None,
        widths: None,
        targets: Vec::new(),
        reused: Vec::new(),
        units: Vec::new(),
        failures: Vec::new(),
        graph: None,
    };
    columns::read(columns::OF_RUN, (row, OF_RUN), &mut command)?;
    Ok(command)
}

fn target(row: &Row<'_>) -> rusqlite::Result<TargetCost> {
    let source: Option<String> = row.get(7)?;
    let writes = row.get::<_, Option<i64>>(6)?.map(unsigned).zip(source);
    let busy = duration(row, 9)?
        .map(|cpu| {
            Ok::<_, rusqlite::Error>(Busy {
                cpu,
                waiting: duration(row, 10)?,
            })
        })
        .transpose()?;
    let phases_reason: Option<String> = row.get(15)?;
    let phases = Phases {
        build: duration(row, 12)?,
        test: duration(row, 13)?,
        lock_wait: duration(row, 14)?,
    };
    let placement: Option<String> = row.get(16)?;
    let counts: [Option<u32>; 4] = [row.get(20)?, row.get(21)?, row.get(22)?, row.get(23)?];
    let mut cost = TargetCost {
        kind: row.get(0)?,
        target: row.get(1)?,
        status: row.get(2)?,
        span: duration(row, 3)?.zip(duration(row, 4)?),
        wall: duration(row, 5)?.unwrap_or_default(),
        cases: match counts {
            [Some(passed), Some(failed), Some(skipped), Some(not_run)] => Some(Cases {
                passed,
                failed,
                skipped,
                not_run,
                overlap: None,
            }),
            _ => None,
        },
        writes: measured(writes, row.get(8)?),
        cpu: measured(busy, row.get(11)?),
        phases: phases_reason.map_or(Ok(phases), Err),
        waits: Waits::default(),
        held: Held::default(),
        why_ran: None,
        ram_bytes: None,
        ram_skipped: None,
        rebuilt: Vec::new(),
        rerun_cause: None,
        placement: placement
            .map(|name| Ok::<_, rusqlite::Error>((name, row.get(17)?)))
            .transpose()?,
        peak_bytes: row.get::<_, Option<i64>>(18)?.map(unsigned),
        average_bytes: None,
        log: row.get(19)?,
    };
    columns::read(columns::OF_TARGET, (row, OF_TARGET), &mut cost)?;
    Ok(cost)
}

fn pass(row: &Row<'_>) -> rusqlite::Result<Reused> {
    let mut pass = Reused {
        target: row.get(0)?,
        origin: row.get(1)?,
        saved: duration(row, 2)?,
        saved_bytes: None,
    };
    columns::read(columns::OF_REUSED, (row, 3), &mut pass)?;
    Ok(pass)
}

fn failure(row: &Row<'_>) -> rusqlite::Result<Failed> {
    Ok(Failed {
        cause: Cause {
            target: row.get(0)?,
            location: row.get(8)?,
            lines: lines(row.get::<_, Option<String>>(9)?.as_deref()),
        },
        case_id: row.get(1)?,
        status: row.get(2)?,
        why: row.get(3)?,
        same_cause: row.get(4)?,
        same_cases: lines(row.get::<_, Option<String>>(5)?.as_deref()),
        rerun: row.get(6)?,
        log: row.get(7)?,
    })
}
