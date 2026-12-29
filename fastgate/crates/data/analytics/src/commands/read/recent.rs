//! The newest commands, whole.

use super::Listing;
use super::window::list;
use super::{duration, lines, measured, parts, unsigned};
use crate::commands::records::fill_graphs;
use crate::commands::{
    Busy, Cases, Cause, Command, Failed, Held, Phases, Reused, TargetCost, Waits,
};
use crate::commands::{columns, units};
use crate::store::SUMMARIES_SCHEMA;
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
    if listing.limit == 0 {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(listing.limit).unwrap_or(i64::MAX);
    let cols = columns(written);
    let out = match listing.project {
        Some(project) => {
            if listing.without.iter().any(|hidden| hidden == project) {
                return Ok(Vec::new());
            }
            let mut statement = conn.prepare(&format!(
                "SELECT {cols} FROM command_run c
                 WHERE c.project = ?3 AND c.started_ms < ?2
                 ORDER BY c.started_ms DESC, c.id DESC LIMIT ?1"
            ))?;
            statement
                .query_map(params![limit, before_ms, project], command)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        }
        None if listing.without.is_empty() => {
            let mut statement = conn.prepare(&format!(
                "SELECT {cols} FROM command_run c
                 WHERE c.started_ms < ?2
                 ORDER BY c.started_ms DESC, c.id DESC LIMIT ?1"
            ))?;
            statement
                .query_map(params![limit, before_ms], command)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        }
        None => {
            let mut statement = conn.prepare(&format!(
                "SELECT {cols} FROM command_run c
                 WHERE c.started_ms < ?2 AND c.project NOT IN (SELECT value FROM json_each(?3))
                 ORDER BY c.started_ms DESC, c.id DESC LIMIT ?1"
            ))?;
            statement
                .query_map(params![limit, before_ms, list(listing.without)], command)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        }
    };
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
/// The same for the columns of a target, after `j.key`.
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

/// `commands` with their targets, reuses and failures, read in one query per child table.
pub(in crate::commands) fn whole(
    conn: &Connection,
    written: u32,
    mut commands: Vec<Command>,
) -> rusqlite::Result<Vec<Command>> {
    if commands.is_empty() {
        return Ok(commands);
    }
    let ids: Vec<&str> = commands.iter().map(|c| c.id.as_str()).collect();
    let ids = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_owned());
    fill_targets(conn, written, &ids, &mut commands)?;
    fill_reused(conn, &ids, &mut commands)?;
    fill_failures(conn, written, &ids, &mut commands)?;
    units::fill(conn, written, &mut commands)?;
    Ok(commands)
}

fn fill_targets(
    conn: &Connection,
    written: u32,
    ids: &str,
    commands: &mut [Command],
) -> rusqlite::Result<()> {
    let newer = columns::select(columns::OF_TARGET, "t.", written);
    let mut statement = conn.prepare_cached(&format!(
        "SELECT j.key, t.kind, t.target, t.status, t.start_ns, t.end_ns, t.wall_ns,
           t.write_bytes, t.write_source, t.write_reason, t.cpu_ns, t.waiting_ns, t.cpu_reason,
           t.build_ns, t.test_ns, t.lock_wait_ns, t.phases_reason, t.placement,
           t.placement_reason, t.peak_bytes, t.log, t.passed, t.failed, t.skipped, t.not_run{newer}
         FROM json_each(?1) j CROSS JOIN command_target t ON t.command_id = j.value"
    ))?;
    let mut rows = statement.query([ids])?;
    let mut current: Option<usize> = None;
    let mut batch: Vec<(Option<i64>, TargetCost)> = Vec::new();
    while let Some(row) = rows.next()? {
        let at: usize = row.get(0)?;
        if current != Some(at) {
            if let Some(prev) = current {
                flush_targets(&mut commands[prev].targets, &mut batch);
            }
            current = Some(at);
        }
        batch.push((row.get(4)?, target(row, 1)?));
    }
    if let Some(prev) = current {
        flush_targets(&mut commands[prev].targets, &mut batch);
    }
    Ok(())
}

fn flush_targets(out: &mut Vec<TargetCost>, batch: &mut Vec<(Option<i64>, TargetCost)>) {
    if batch.len() > 1 {
        batch.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.target.cmp(&b.1.target)));
    }
    out.extend(batch.drain(..).map(|(_, cost)| cost));
}

fn fill_reused(conn: &Connection, ids: &str, commands: &mut [Command]) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(
        "SELECT j.key, r.target, r.origin, r.saved_ns
         FROM json_each(?1) j CROSS JOIN command_reused r ON r.command_id = j.value",
    )?;
    let mut rows = statement.query([ids])?;
    while let Some(row) = rows.next()? {
        let at: usize = row.get(0)?;
        commands[at].reused.push(Reused {
            target: row.get(1)?,
            origin: row.get(2)?,
            saved: duration(row, 3)?,
        });
    }
    Ok(())
}

fn fill_failures(
    conn: &Connection,
    written: u32,
    ids: &str,
    commands: &mut [Command],
) -> rusqlite::Result<()> {
    let sql = match written >= SUMMARIES_SCHEMA {
        true => {
            "SELECT j.key, f.rowid, f.target, f.case_id, f.status, f.why, f.same_cause,
               f.same_cases, f.rerun, f.log, c.location, c.cause
             FROM json_each(?1) j
             CROSS JOIN command_failure f ON f.command_id = j.value
             LEFT JOIN failure_cause c ON c.project = f.project AND c.cause_key = f.cause_key"
        }
        false => {
            "SELECT j.key, f.rowid, f.target, f.case_id, f.status, f.why, f.same_cause,
               f.same_cases, f.rerun, f.log, c.location, c.cause
             FROM json_each(?1) j
             CROSS JOIN command_failure f ON f.command_id = j.value
             CROSS JOIN command_run r ON r.id = f.command_id
             LEFT JOIN failure_cause c ON c.project = r.project AND c.cause_key = f.cause_key"
        }
    };
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query([ids])?;
    let mut current: Option<usize> = None;
    let mut batch: Vec<(i64, Failed)> = Vec::new();
    while let Some(row) = rows.next()? {
        let at: usize = row.get(0)?;
        if current != Some(at) {
            if let Some(prev) = current {
                flush_failures(&mut commands[prev].failures, &mut batch);
            }
            current = Some(at);
        }
        batch.push((row.get(1)?, failure(row, 2)?));
    }
    if let Some(prev) = current {
        flush_failures(&mut commands[prev].failures, &mut batch);
    }
    Ok(())
}

fn flush_failures(out: &mut Vec<Failed>, batch: &mut Vec<(i64, Failed)>) {
    if batch.len() > 1 {
        batch.sort_by_key(|(rowid, _)| *rowid);
    }
    out.extend(batch.drain(..).map(|(_, failed)| failed));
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

fn target(row: &Row<'_>, at: usize) -> rusqlite::Result<TargetCost> {
    let source: Option<String> = row.get(at + 7)?;
    let writes = row.get::<_, Option<i64>>(at + 6)?.map(unsigned).zip(source);
    let busy = duration(row, at + 9)?
        .map(|cpu| {
            Ok::<_, rusqlite::Error>(Busy {
                cpu,
                waiting: duration(row, at + 10)?,
            })
        })
        .transpose()?;
    let phases_reason: Option<String> = row.get(at + 15)?;
    let phases = Phases {
        build: duration(row, at + 12)?,
        test: duration(row, at + 13)?,
        lock_wait: duration(row, at + 14)?,
    };
    let placement: Option<String> = row.get(at + 16)?;
    let counts: [Option<u32>; 4] = [
        row.get(at + 20)?,
        row.get(at + 21)?,
        row.get(at + 22)?,
        row.get(at + 23)?,
    ];
    let mut cost = TargetCost {
        kind: row.get(at)?,
        target: row.get(at + 1)?,
        status: row.get(at + 2)?,
        span: duration(row, at + 3)?.zip(duration(row, at + 4)?),
        wall: duration(row, at + 5)?.unwrap_or_default(),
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
        writes: measured(writes, row.get(at + 8)?),
        cpu: measured(busy, row.get(at + 11)?),
        phases: phases_reason.map_or(Ok(phases), Err),
        waits: Waits::default(),
        held: Held::default(),
        why_ran: None,
        rebuilt: Vec::new(),
        rerun_cause: None,
        placement: placement
            .map(|name| Ok::<_, rusqlite::Error>((name, row.get(at + 17)?)))
            .transpose()?,
        peak_bytes: row.get::<_, Option<i64>>(at + 18)?.map(unsigned),
        average_bytes: None,
        log: row.get(at + 19)?,
    };
    columns::read(columns::OF_TARGET, (row, at + OF_TARGET), &mut cost)?;
    Ok(cost)
}

fn failure(row: &Row<'_>, at: usize) -> rusqlite::Result<Failed> {
    Ok(Failed {
        cause: Cause {
            target: row.get(at)?,
            location: row.get(at + 8)?,
            lines: lines(row.get::<_, Option<String>>(at + 9)?.as_deref()),
        },
        case_id: row.get(at + 1)?,
        status: row.get(at + 2)?,
        why: row.get(at + 3)?,
        same_cause: row.get(at + 4)?,
        same_cases: lines(row.get::<_, Option<String>>(at + 5)?.as_deref()),
        rerun: row.get(at + 6)?,
        log: row.get(at + 7)?,
    })
}
