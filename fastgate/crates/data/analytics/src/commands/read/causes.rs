//! The causes seen last, and whether each still fails.

use super::{Passed, Place, Seen, lines};
use crate::commands::Cause;
use rusqlite::{Connection, OptionalExtension, params};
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
    let passes = passes(conn, &chosen, before_ms)?;
    Ok(chosen.into_iter().map(|c| told(c, &passes)).collect())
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

/// The passes of one project (`?1`) of the targets and commands named in `?4`, a JSON list, that
/// started from `?2` up to `?3`. A reused pass counts, because the same inputs passed; a command
/// passes when it exits 0.
fn pass_sql(also: &str, tail: &str) -> String {
    let within = "c.project = ?1 AND c.started_ms >= ?2 AND c.started_ms < ?3";
    let named = "IN (SELECT value FROM json_each(?4))";
    format!(
        "SELECT t.target, c.worktree, c.started_ms, c.commit_id, c.filter
         FROM command_run c JOIN command_target t ON t.command_id = c.id
         WHERE {within} AND t.status = 'passed' AND t.target {named} {also}
         UNION ALL
         SELECT r.target, c.worktree, c.started_ms, c.commit_id, c.filter
         FROM command_run c JOIN command_reused r ON r.command_id = c.id
         WHERE {within} AND r.target {named} {also}
         UNION ALL
         SELECT c.command, c.worktree, c.started_ms, c.commit_id, c.filter FROM command_run c
         WHERE {within} AND c.exit = 0 AND c.command {named} {also}
         {tail}"
    )
}

/// The passes the chosen causes are judged by: those of each project's failing work from its
/// first chosen failure on, read in one walk. A place whose last failure no pass there answers
/// takes the newest pass before that which does, however long before.
fn passes(conn: &Connection, chosen: &[Chosen], before_ms: i64) -> rusqlite::Result<Passes> {
    let mut projects: HashMap<&str, (i64, Vec<&str>)> = HashMap::new();
    for c in chosen {
        let (from, targets) = projects.entry(&c.project).or_insert((i64::MAX, Vec::new()));
        *from = (*from).min(c.met.first().map_or(i64::MAX, |m| m.started_ms));
        targets.push(&c.cause.target);
    }
    let mut out = Passes::new();
    let mut walk = conn.prepare_cached(&pass_sql("", "ORDER BY 3"))?;
    for (project, (from, targets)) in &projects {
        let named = serde_json::to_string(targets).unwrap_or_default();
        let mut rows = walk.query(params![project, from, before_ms, named])?;
        while let Some(row) = rows.next()? {
            let key = ((*project).to_owned(), row.get(0)?, row.get(1)?);
            out.entry(key).or_default().push(pass(row)?);
        }
    }
    let mut earlier = conn.prepare_cached(&pass_sql(
        "AND c.worktree = ?5 AND (c.filter IS NULL OR c.filter = ?6)",
        "ORDER BY 3 DESC LIMIT 1",
    ))?;
    for c in chosen {
        let from = projects.get(c.project.as_str()).map_or(i64::MAX, |p| p.0);
        let named = serde_json::to_string(&[&c.cause.target]).unwrap_or_default();
        for last in last_per_worktree(&c.met) {
            let key = (
                c.project.clone(),
                c.cause.target.clone(),
                last.worktree.clone(),
            );
            let here = out.get(&key).map(Vec::as_slice).unwrap_or_default();
            if here.iter().any(|p| answers(p, last)) {
                continue;
            }
            let args = params![c.project, i64::MIN, from, named, last.worktree, last.filter];
            if let Some(found) = earlier.query_row(args, pass).optional()? {
                out.entry(key).or_default().insert(0, found);
            }
        }
    }
    Ok(out)
}

fn pass(row: &rusqlite::Row<'_>) -> rusqlite::Result<Pass> {
    Ok(Pass {
        started_ms: row.get(2)?,
        commit: row.get(3)?,
        filter: row.get(4)?,
    })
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

/// A pass answers a failure when it ran the whole of the work or the same part of it.
fn answers(p: &Pass, m: &Met) -> bool {
    p.filter.is_none() || p.filter == m.filter
}

/// One cause with what its failures say of it.
fn told(chosen: Chosen, passes: &Passes) -> Seen {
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
    fill(&mut seen, &met, passes);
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
    for last in last_per_worktree(met) {
        let key = (
            cause.project.clone(),
            cause.cause.target.clone(),
            last.worktree.clone(),
        );
        let here: Vec<&Met> = met.iter().filter(|o| o.worktree == last.worktree).collect();
        let passes = passes.get(&key).map(Vec::as_slice).unwrap_or_default();
        cause.places.push(place(last, &here, passes));
    }
}

/// How `last`'s worktree stands, from the failures met there and the passes of the same work,
/// both oldest first. Each pair of failures looks only at the passes between them.
fn place(last: &Met, met: &[&Met], passes: &[Pass]) -> Place {
    let came_back = met.windows(2).filter(|pair| {
        let [before, after] = pair else { return false };
        let from = passes.partition_point(|p| p.started_ms <= before.started_ms);
        passes[from..]
            .iter()
            .take_while(|p| p.started_ms < after.started_ms)
            .any(|p| answers(p, before))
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
