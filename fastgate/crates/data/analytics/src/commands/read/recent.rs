//! The newest commands, whole.

use super::Listing;
use super::window::list;
use super::{duration, lines, measured, parts, unsigned};
use crate::commands::WhyRan;
use crate::commands::short_id;
use crate::commands::{Busy, Cases, Cause, Command, Failed, Phases, Reused, TargetCost, Waits};
use crate::store::{
    ASKED_SCHEMA, MEANS_SCHEMA, OVERLAP_SCHEMA, SAVED_SCHEMA, SHORT_ID_SCHEMA, STARTER_SCHEMA,
    WAITS_SCHEMA, WHY_RAN_SCHEMA,
};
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
    let mut statement = conn.prepare(&format!(
        "SELECT {} FROM command_run c WHERE started_ms < ?2 AND (?3 IS NULL OR project = ?3)
           AND project NOT IN (SELECT value FROM json_each(?4))
         ORDER BY started_ms DESC, id DESC LIMIT ?1",
        columns(written)
    ))?;
    let limit = i64::try_from(listing.limit).unwrap_or(i64::MAX);
    let out = statement
        .query_map(
            params![limit, before_ms, listing.project, list(listing.without)],
            command,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    whole(conn, written, out)
}

/// The columns [`command`] reads, of `command_run c` in a store at schema `written`.
pub(in crate::commands) fn columns(written: u32) -> String {
    // A store that no command of this build has written yet lacks the newest columns.
    let newest = |schema, columns: &'static str, absent: &'static str| match written >= schema {
        true => columns,
        false => absent,
    };
    format!(
        "c.id, c.project, c.started_ms, c.command, c.worktree, c.commit_id, c.filter, c.fastgate,
         c.exit, c.whole_ns, c.waited_ns, c.ready_ns, c.built_ns, c.tested_ns, c.finished_ns,
         c.parts_reason, c.wait_reason, {}, {}, {}, {}, {}",
        newest(
            ASKED_SCHEMA,
            "c.args, c.wait_kind, c.edited, c.grant_bytes",
            "NULL, NULL, NULL, NULL"
        ),
        newest(SAVED_SCHEMA, "c.saved_ms", "NULL"),
        newest(
            STARTER_SCHEMA,
            "c.started_by, c.agent, c.agent_session",
            "NULL, NULL, NULL"
        ),
        newest(MEANS_SCHEMA, "c.grant_threads", "NULL"),
        newest(SHORT_ID_SCHEMA, "c.short_id, c.report", "NULL, NULL"),
    )
}

/// `commands` with their targets, reuses and failures.
pub(in crate::commands) fn whole(
    conn: &Connection,
    written: u32,
    mut commands: Vec<Command>,
) -> rusqlite::Result<Vec<Command>> {
    let newest = |schema, columns: &'static str, absent: &'static str| match written >= schema {
        true => columns,
        false => absent,
    };
    let mut targets = conn.prepare_cached(&format!(
        "SELECT kind, target, status, start_ns, end_ns, wall_ns, write_bytes, write_source,
           write_reason, cpu_ns, waiting_ns, cpu_reason, build_ns, test_ns, lock_wait_ns,
           phases_reason, placement, placement_reason, peak_bytes, log, passed, failed, skipped,
           not_run, {}, {}, {}, {}
         FROM command_target WHERE command_id = ?1 ORDER BY start_ns, target",
        newest(MEANS_SCHEMA, "average_bytes", "NULL"),
        newest(OVERLAP_SCHEMA, "overlap", "NULL"),
        newest(WAITS_SCHEMA, "others_wait_ns, broker_wait_ns", "NULL, NULL"),
        newest(
            WHY_RAN_SCHEMA,
            "why_ran, ran_changed, ran_name",
            "NULL, NULL, NULL"
        ),
    ))?;
    let mut reused = conn.prepare_cached(
        "SELECT target, origin, saved_ns FROM command_reused WHERE command_id = ?1 ORDER BY target",
    )?;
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
            .query_map([&command.id], |row| {
                Ok(Reused {
                    target: row.get(0)?,
                    origin: row.get(1)?,
                    saved: duration(row, 2)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        command.failures = failures
            .query_map([&command.id, &command.project], failure)?
            .collect::<Result<_, _>>()?;
    }
    Ok(commands)
}

pub(in crate::commands) fn command(row: &Row<'_>) -> rusqlite::Result<Command> {
    let (id, project, name): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(3)?);
    let started_ms = row.get(2)?;
    let args: Option<String> = row.get(17)?;
    let short_id = match row.get::<_, Option<String>>(26)? {
        // An export from before short IDs is read with empty ones, because its hidden words would
        // make another ID than its machine shows.
        Some(kept) => Some(kept).filter(|kept| !kept.is_empty()),
        None => Some(short_id::made(
            &project,
            started_ms,
            &name,
            args.as_deref(),
            &id,
        )),
    };
    Ok(Command {
        id,
        short_id,
        project,
        started_ms,
        saved_ms: row.get(21)?,
        command: name,
        worktree: row.get(4)?,
        commit: row.get(5)?,
        filter: row.get(6)?,
        fastgate: row.get(7)?,
        report: row.get(27)?,
        exit: row.get(8)?,
        whole: duration(row, 9)?.unwrap_or_default(),
        parts: measured(parts(row, 10)?, row.get(15)?),
        wait_reason: row.get(16)?,
        args: args.and_then(|args| serde_json::from_str(&args).ok()),
        started_by: Starter::from_parts(
            row.get::<_, Option<String>>(22)?.as_deref(),
            row.get(23)?,
            row.get(24)?,
        ),
        wait_kind: row.get(18)?,
        edited: row.get(19)?,
        grant_bytes: row.get::<_, Option<i64>>(20)?.map(unsigned),
        grant_threads: row.get(25)?,
        targets: Vec::new(),
        reused: Vec::new(),
        failures: Vec::new(),
    })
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
    let why_ran = row.get::<_, Option<String>>(28)?.map(|why| {
        Ok::<_, rusqlite::Error>(WhyRan {
            why,
            changed: lines(row.get::<_, Option<String>>(29)?.as_deref()),
            name: row.get(30)?,
        })
    });
    let counts: [Option<u32>; 4] = [row.get(20)?, row.get(21)?, row.get(22)?, row.get(23)?];
    Ok(TargetCost {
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
                overlap: row.get(25)?,
            }),
            _ => None,
        },
        writes: measured(writes, row.get(8)?),
        cpu: measured(busy, row.get(11)?),
        phases: phases_reason.map_or(Ok(phases), Err),
        waits: Waits {
            others: duration(row, 26)?,
            broker: duration(row, 27)?,
        },
        why_ran: why_ran.transpose()?,
        placement: placement
            .map(|name| Ok::<_, rusqlite::Error>((name, row.get(17)?)))
            .transpose()?,
        peak_bytes: row.get::<_, Option<i64>>(18)?.map(unsigned),
        average_bytes: row.get::<_, Option<i64>>(24)?.map(unsigned),
        log: row.get(19)?,
    })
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
