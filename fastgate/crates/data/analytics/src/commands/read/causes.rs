//! The causes seen last, and whether each still fails.

use super::{Passed, Place, Seen, lines};
use crate::commands::Cause;
use rusqlite::{Connection, OptionalExtension, params};

/// One failure of a kept command.
struct Met {
    worktree: String,
    started_ms: i64,
    ended_ms: i64,
    commit: Option<String>,
    filter: Option<String>,
    command: String,
    status: String,
    cases: Vec<String>,
    /// How many tests met it, with those whose names were not kept.
    count: u32,
    rerun: Option<String>,
    log: Option<String>,
}

/// One of the causes to list, with its kept failures, oldest first.
struct Chosen {
    project: String,
    key: String,
    cause: Cause,
    first_ms: i64,
    met: Vec<Met>,
}

impl Chosen {
    /// When its newest kept failure ended.
    fn newest(&self) -> i64 {
        self.met.last().map_or(i64::MIN, |m| m.ended_ms)
    }
}

/// The newest `limit` causes, from the commands that started before `before_ms`. A cause only
/// later commands met is left out before the causes are counted, so it takes no other's place.
pub(in crate::commands) fn seen(
    conn: &Connection,
    limit: usize,
    before_ms: i64,
) -> rusqlite::Result<Vec<Seen>> {
    let chosen = newest(conn, limit, before_ms)?;
    chosen
        .into_iter()
        .map(|c| told(conn, c, before_ms))
        .collect()
}

/// The causes in the order they are listed. A cause's `last_ms` is when the newest command that
/// met it ended, so once `limit` causes ended later than the next one's `last_ms`, no cause after
/// it can take their place, and the walk stops instead of reading every kept failure.
fn newest(conn: &Connection, limit: usize, before_ms: i64) -> rusqlite::Result<Vec<Chosen>> {
    let mut out: Vec<Chosen> = Vec::new();
    if limit == 0 {
        return Ok(out);
    }
    let mut causes = conn.prepare(
        "SELECT project, cause_key, target, location, cause, first_ms, last_ms FROM failure_cause
         ORDER BY last_ms DESC",
    )?;
    let mut rows = causes.query([])?;
    while let Some(row) = rows.next()? {
        let last_ms: i64 = row.get(6)?;
        if out.len() >= limit && out.last().is_some_and(|c| c.newest() > last_ms) {
            break;
        }
        let (project, key): (String, String) = (row.get(0)?, row.get(1)?);
        let met = met(conn, &project, &key, before_ms)?;
        if met.is_empty() {
            continue;
        }
        let cause = Cause {
            target: row.get(2)?,
            location: row.get(3)?,
            lines: lines(row.get::<_, Option<String>>(4)?.as_deref()),
        };
        let first_ms = row.get(5)?;
        out.push(Chosen {
            project,
            key,
            cause,
            first_ms,
            met,
        });
        out.sort_by(|a, b| {
            let by_key = || (&a.project, &a.key).cmp(&(&b.project, &b.key));
            b.newest().cmp(&a.newest()).then_with(by_key)
        });
        out.truncate(limit);
    }
    Ok(out)
}

/// The kept failures of one cause that started before `before_ms`, oldest first. The failures
/// lead the join, so they are found by their cause and not by walking every command of the
/// project, which SQLite otherwise prefers.
fn met(conn: &Connection, project: &str, key: &str, before_ms: i64) -> rusqlite::Result<Vec<Met>> {
    let mut statement = conn.prepare_cached(
        "SELECT c.worktree, c.started_ms, c.commit_id, c.filter, c.id, f.status, f.case_id,
           f.same_cause, f.same_cases, f.rerun, f.log, c.started_ms + c.whole_ns / 1000000
         FROM command_failure f CROSS JOIN command_run c ON c.id = f.command_id
         WHERE f.cause_key = ?2 AND c.project = ?1 AND c.started_ms < ?3
         ORDER BY c.started_ms, f.rowid",
    )?;
    let mut rows = statement.query(params![project, key, before_ms])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let case: String = row.get(6)?;
        let mut cases = lines(row.get::<_, Option<String>>(8)?.as_deref());
        let mut count = row.get::<_, u32>(7)?;
        if !case.is_empty() {
            cases.insert(0, case);
            count = count.saturating_add(1);
        }
        out.push(Met {
            worktree: row.get(0)?,
            started_ms: row.get(1)?,
            commit: row.get(2)?,
            filter: row.get(3)?,
            command: row.get(4)?,
            status: row.get(5)?,
            cases,
            count,
            rerun: row.get(9)?,
            log: row.get(10)?,
            ended_ms: row.get(11)?,
        });
    }
    Ok(out)
}

/// The first or last pass, as `order` says, of the same work as a failure, in project `?1`, that
/// started after `?2` and before `?3` in worktree `?4`: of target or command `?6`, run whole or
/// with the failure's filter `?5`. A reused pass counts, because the same inputs passed; a command
/// passes when it exits 0. It is read along the project's starts and stops at the first it finds,
/// so it costs the runs up to that pass, not the history.
fn pass_sql(order: &str) -> String {
    format!(
        "SELECT c.started_ms, c.commit_id FROM command_run c
         WHERE c.project = ?1 AND c.started_ms > ?2 AND c.started_ms < ?3 AND c.worktree = ?4
           AND (c.filter IS NULL OR c.filter = ?5)
           AND ((c.exit = 0 AND c.command = ?6)
             OR EXISTS (SELECT 1 FROM command_target t
                        WHERE t.command_id = c.id AND t.target = ?6 AND t.status = 'passed')
             OR EXISTS (SELECT 1 FROM command_reused r
                        WHERE r.command_id = c.id AND r.target = ?6))
         ORDER BY c.started_ms {order} LIMIT 1"
    )
}

/// The last failure in each worktree, newest first.
fn last_per_worktree(met: &[Met]) -> Vec<&Met> {
    let mut out: Vec<&Met> = Vec::new();
    for m in met.iter().rev() {
        if out.iter().all(|o| o.worktree != m.worktree) {
            out.push(m);
        }
    }
    out
}

/// One cause with what its failures say of it.
fn told(conn: &Connection, chosen: Chosen, before_ms: i64) -> rusqlite::Result<Seen> {
    let Chosen {
        project,
        key,
        cause,
        first_ms,
        met,
    } = chosen;
    let mut seen = Seen {
        project,
        key,
        cause,
        status: String::new(),
        first_ms,
        first_commit: None,
        last_ms: first_ms,
        commands: 0,
        last_command: String::new(),
        cases: Vec::new(),
        case_count: 0,
        rerun: None,
        log: None,
        places: Vec::new(),
    };
    fill(conn, &mut seen, &met, before_ms)?;
    Ok(seen)
}
/// Fills `cause` from its failures, oldest first.
fn fill(conn: &Connection, cause: &mut Seen, met: &[Met], before_ms: i64) -> rusqlite::Result<()> {
    let Some((first, last)) = met.first().zip(met.last()) else {
        return Ok(());
    };
    cause.status.clone_from(&last.status);
    cause.last_ms = last.ended_ms;
    // A command dated ahead can be the one that met it first; the first one shown is then meant.
    cause.first_ms = cause.first_ms.min(first.ended_ms);
    if first.started_ms <= cause.first_ms {
        cause.first_commit.clone_from(&first.commit);
    }
    cause.last_command.clone_from(&last.command);
    for m in met.iter().filter(|m| m.command == last.command) {
        cause.cases.extend(m.cases.iter().cloned());
        cause.case_count = cause.case_count.saturating_add(m.count);
        cause.rerun = cause.rerun.take().or_else(|| m.rerun.clone());
        cause.log = cause.log.take().or_else(|| m.log.clone());
    }
    let mut ids: Vec<&str> = met.iter().map(|m| m.command.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    cause.commands = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    for last in last_per_worktree(met) {
        let here: Vec<&Met> = met.iter().filter(|o| o.worktree == last.worktree).collect();
        let work = (cause.project.as_str(), cause.cause.target.as_str());
        let place = place(conn, work, &here, before_ms)?;
        cause.places.push(place);
    }
    Ok(())
}

/// How a worktree stands, from the failures met there, oldest first, and the passes of the same
/// work: how often a pass came between two failures, and the newest pass, before or after them.
fn place(
    conn: &Connection,
    (project, target): (&str, &str),
    met: &[&Met],
    before_ms: i64,
) -> rusqlite::Result<Place> {
    let mut first = conn.prepare_cached(&pass_sql("ASC"))?;
    let mut came_back = 0_u32;
    for pair in met.windows(2) {
        let [before, after] = pair else { continue };
        let args = params![
            project,
            before.started_ms,
            after.started_ms,
            before.worktree,
            before.filter,
            target
        ];
        if first.exists(args)? {
            came_back = came_back.saturating_add(1);
        }
    }
    let last = met.last().copied();
    let mut newest = conn.prepare_cached(&pass_sql("DESC"))?;
    let passed = match last {
        Some(last) => {
            let args = params![
                project,
                i64::MIN,
                before_ms,
                last.worktree,
                last.filter,
                target
            ];
            let found = |row: &rusqlite::Row<'_>| {
                Ok(Passed {
                    at_ms: row.get(0)?,
                    commit: row.get(1)?,
                })
            };
            newest.query_row(args, found).optional()?
        }
        None => None,
    };
    Ok(Place {
        worktree: last.map(|l| l.worktree.clone()).unwrap_or_default(),
        last_ms: last.map_or(0, |l| l.started_ms),
        came_back,
        passed,
    })
}
