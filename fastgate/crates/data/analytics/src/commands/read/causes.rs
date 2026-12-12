//! The causes seen last, and whether each still fails.

use super::{Passed, Place, Seen, lines};
use crate::commands::Cause;
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashMap;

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

/// One pass of a target, or of a command as a whole.
struct Pass {
    started_ms: i64,
    commit: Option<String>,
    filter: Option<String>,
}

/// Passes by project, target and worktree, oldest first.
type Passes = HashMap<(String, String, String), Vec<Pass>>;

/// The newest `limit` causes, from the commands that started before `before_ms`. A cause only
/// later commands met is left out before the causes are counted, so it takes no other's place.
pub(super) fn seen(conn: &Connection, limit: usize, before_ms: i64) -> rusqlite::Result<Vec<Seen>> {
    let mut met: Vec<_> = met(conn, before_ms)?.into_iter().collect();
    let newest = |met: &[Met]| met.last().map(|m| m.ended_ms);
    met.sort_unstable_by(|(a, a_met), (b, b_met)| {
        newest(b_met).cmp(&newest(a_met)).then_with(|| a.cmp(b))
    });
    met.truncate(limit);
    let passes = passes(conn, before_ms)?;
    let mut statement = conn.prepare(
        "SELECT target, location, cause, first_ms FROM failure_cause
         WHERE project = ?1 AND cause_key = ?2",
    )?;
    let mut out = Vec::with_capacity(met.len());
    for ((project, key), met) in met {
        let found = statement.query_row([&project, &key], |row| {
            let cause = Cause {
                target: row.get(0)?,
                location: row.get(1)?,
                lines: lines(row.get::<_, Option<String>>(2)?.as_deref()),
            };
            Ok((cause, row.get(3)?))
        });
        if let Some((cause, first_ms)) = found.optional()? {
            out.push(told((project, key), cause, first_ms, &met, &passes));
        }
    }
    Ok(out)
}

/// Every kept failure by project and cause, oldest first.
fn met(conn: &Connection, before_ms: i64) -> rusqlite::Result<HashMap<(String, String), Vec<Met>>> {
    let mut statement = conn.prepare(
        "SELECT c.project, f.cause_key, c.worktree, c.started_ms, c.commit_id, c.filter, c.id,
           f.status, f.case_id, f.same_cause, f.same_cases, f.rerun, f.log,
           c.started_ms + c.whole_ns / 1000000
         FROM command_failure f JOIN command_run c ON c.id = f.command_id
         WHERE c.started_ms < ?1
         ORDER BY c.started_ms, f.rowid",
    )?;
    let mut rows = statement.query([before_ms])?;
    let mut out: HashMap<_, Vec<Met>> = HashMap::new();
    while let Some(row) = rows.next()? {
        let case: String = row.get(8)?;
        let mut cases = lines(row.get::<_, Option<String>>(10)?.as_deref());
        let mut count = row.get::<_, u32>(9)?;
        if !case.is_empty() {
            cases.insert(0, case);
            count = count.saturating_add(1);
        }
        out.entry((row.get(0)?, row.get(1)?))
            .or_default()
            .push(Met {
                worktree: row.get(2)?,
                started_ms: row.get(3)?,
                commit: row.get(4)?,
                filter: row.get(5)?,
                command: row.get(6)?,
                status: row.get(7)?,
                cases,
                count,
                rerun: row.get(11)?,
                log: row.get(12)?,
                ended_ms: row.get(13)?,
            });
    }
    Ok(out)
}

/// The passes of every target and command that ever failed. A reused pass counts, because the
/// same inputs passed; a command passes when it exits 0.
fn passes(conn: &Connection, before_ms: i64) -> rusqlite::Result<Passes> {
    let mut statement = conn.prepare(
        "WITH failing AS (SELECT DISTINCT target FROM failure_cause)
         SELECT c.project, t.target, c.worktree, c.started_ms, c.commit_id, c.filter
         FROM command_run c JOIN command_target t ON t.command_id = c.id
         WHERE t.status = 'passed' AND t.target IN failing AND c.started_ms < ?1
         UNION ALL
         SELECT c.project, r.target, c.worktree, c.started_ms, c.commit_id, c.filter
         FROM command_run c JOIN command_reused r ON r.command_id = c.id
         WHERE r.target IN failing AND c.started_ms < ?1
         UNION ALL
         SELECT project, command, worktree, started_ms, commit_id, filter FROM command_run
         WHERE exit = 0 AND command IN failing AND started_ms < ?1
         ORDER BY 4",
    )?;
    let mut rows = statement.query([before_ms])?;
    let mut out = Passes::new();
    while let Some(row) = rows.next()? {
        out.entry((row.get(0)?, row.get(1)?, row.get(2)?))
            .or_default()
            .push(Pass {
                started_ms: row.get(3)?,
                commit: row.get(4)?,
                filter: row.get(5)?,
            });
    }
    Ok(out)
}

/// One cause with what its failures say of it, oldest first in `met`.
fn told(
    (project, key): (String, String),
    cause: Cause,
    first_ms: i64,
    met: &[Met],
    passes: &Passes,
) -> Seen {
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
    fill(&mut seen, met, passes);
    seen
}

/// Fills `cause` from its failures, oldest first.
fn fill(cause: &mut Seen, met: &[Met], passes: &Passes) {
    let Some((first, last)) = met.first().zip(met.last()) else {
        return;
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
    for m in met.iter().rev() {
        if cause
            .places
            .iter()
            .all(|place| place.worktree != m.worktree)
        {
            let key = (
                cause.project.clone(),
                cause.cause.target.clone(),
                m.worktree.clone(),
            );
            let here: Vec<&Met> = met.iter().filter(|o| o.worktree == m.worktree).collect();
            let passes = passes.get(&key).map(Vec::as_slice).unwrap_or_default();
            cause.places.push(place(m, &here, passes));
        }
    }
}

/// How `last`'s worktree stands, from the failures met there and the passes of the same work.
fn place(last: &Met, met: &[&Met], passes: &[Pass]) -> Place {
    let answers = |p: &Pass, m: &Met| p.filter.is_none() || p.filter == m.filter;
    let came_back = met.windows(2).filter(|pair| {
        let [before, after] = pair else { return false };
        passes.iter().any(|p| {
            answers(p, before)
                && p.started_ms > before.started_ms
                && p.started_ms < after.started_ms
        })
    });
    Place {
        worktree: last.worktree.clone(),
        last_ms: last.started_ms,
        came_back: u32::try_from(came_back.count()).unwrap_or(u32::MAX),
        passed: passes
            .iter()
            .rev()
            .find(|p| answers(p, last))
            .map(|p| Passed {
                at_ms: p.started_ms,
                commit: p.commit.clone(),
            }),
    }
}
