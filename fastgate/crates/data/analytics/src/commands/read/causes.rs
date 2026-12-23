//! The causes seen last, and whether each still fails.
//!
//! The read costs the causes it lists, not every failure kept of them: a cause's commands and
//! worktrees are counted inside `command_failure_by_place`, and only the newest [`NEWEST`]
//! failures of each worktree are read.

use super::{Passed, Place, Seen, lines};
use crate::commands::{Cause, ShownBy, shown, shown_columns};
use crate::store::SUMMARIES_SCHEMA;
use rusqlite::{Connection, OptionalExtension, params};

/// How many of a cause's newest failures in one worktree are read: a pass between two of them
/// counts as a came-back.
const NEWEST: i64 = 20;

/// One failure of a kept command.
struct Met {
    worktree: String,
    started_ms: i64,
    ended_ms: i64,
    commit: Option<String>,
    filter: Option<String>,
    by: ShownBy,
    status: String,
    cases: Vec<String>,
    /// How many tests met it, with those whose names were not kept.
    count: u32,
    rerun: Option<String>,
    log: Option<String>,
}

/// One worktree a cause was met in, with its newest failures, oldest first.
struct Here {
    met: Vec<Met>,
}

impl Here {
    fn last(&self) -> Option<&Met> {
        self.met.last()
    }
}

/// One of the causes to list.
struct Chosen {
    project: String,
    key: String,
    cause: Cause,
    first_ms: i64,
    /// Its oldest kept failure.
    first: Met,
    /// How many kept commands met it.
    commands: u32,
    /// Newest failure first.
    places: Vec<Here>,
}

impl Chosen {
    /// Its newest kept failure.
    fn last(&self) -> &Met {
        self.places
            .first()
            .and_then(Here::last)
            .unwrap_or(&self.first)
    }

    /// When its newest kept failure ended.
    fn newest(&self) -> i64 {
        self.last().ended_ms
    }
}

/// Where the causes are read from: the commands that started before `before_ms`.
pub(in crate::commands) struct At<'a> {
    pub(in crate::commands) conn: &'a Connection,
    pub(in crate::commands) before_ms: i64,
    /// The store's schema.
    pub(in crate::commands) written: u32,
    /// Projects whose causes take no other's place.
    pub(in crate::commands) without: &'a [String],
}

impl At<'_> {
    /// Whether each failure carries its command's project, worktree and start (step 16). An older
    /// store is read through each failure's command until this build's first write moves it on.
    fn placed(&self) -> bool {
        self.written >= SUMMARIES_SCHEMA
    }

    /// The table that holds a failure's project, worktree and start.
    fn of(&self) -> &'static str {
        if self.placed() { "f" } else { "c" }
    }
}

/// The newest `limit` causes. A cause only later commands met is left out before the causes are
/// counted, so it takes no other's place.
pub(in crate::commands) fn seen(at: &At<'_>, limit: usize) -> rusqlite::Result<Vec<Seen>> {
    let chosen = newest(at, limit)?;
    chosen.into_iter().map(|c| told(at, c)).collect()
}

/// The causes in the order they are listed. A cause's `last_ms` is when the newest command that
/// met it ended, so once `limit` causes ended later than the next one's `last_ms`, no cause after
/// it can take their place, and the walk stops instead of reading every kept cause.
fn newest(at: &At<'_>, limit: usize) -> rusqlite::Result<Vec<Chosen>> {
    let mut out: Vec<Chosen> = Vec::new();
    if limit == 0 {
        return Ok(out);
    }
    let mut causes = at.conn.prepare(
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
        if at.without.contains(&project) {
            continue;
        }
        let cause = Cause {
            target: row.get(2)?,
            location: row.get(3)?,
            lines: lines(row.get::<_, Option<String>>(4)?.as_deref()),
        };
        let Some(chosen) = chosen(at, (project, key), cause, row.get(5)?)? else {
            continue;
        };
        out.push(chosen);
        out.sort_by(|a, b| {
            let by_key = || (&a.project, &a.key).cmp(&(&b.project, &b.key));
            b.newest().cmp(&a.newest()).then_with(by_key)
        });
        out.truncate(limit);
    }
    Ok(out)
}

/// One cause with its places, or `None` when no command before `before_ms` met it.
fn chosen(
    at: &At<'_>,
    (project, key): (String, String),
    cause: Cause,
    first_ms: i64,
) -> rusqlite::Result<Option<Chosen>> {
    let mut counted = at.conn.prepare_cached(&counted_sql(at.placed()))?;
    let worktrees: Vec<(String, i64, u32)> = counted
        .query_map(params![project, key, at.before_ms], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let Some((oldest, oldest_ms, _)) = worktrees.iter().min_by_key(|(_, ms, _)| *ms) else {
        return Ok(None);
    };
    let first = met(at, (&project, &key, oldest), MetAsk::Oldest(*oldest_ms))?;
    let Some(first) = first.into_iter().next() else {
        return Ok(None);
    };
    let mut places = Vec::new();
    for (worktree, _, _) in &worktrees {
        let met = met(at, (&project, &key, worktree), MetAsk::Newest(at.before_ms))?;
        places.push(Here { met });
    }
    places.sort_by_key(|here| std::cmp::Reverse(here.last().map(|m| (m.started_ms, m.ended_ms))));
    let commands = worktrees.iter().map(|(_, _, n)| *n).sum();
    Ok(Some(Chosen {
        project,
        key,
        cause,
        first_ms,
        first,
        commands,
        places,
    }))
}

/// Each worktree a cause `?2` of project `?1` was met in by a command that started before `?3`:
/// its oldest failure's start, and how many commands met it there. Placed failures answer it
/// inside `command_failure_by_place`; a store from before step 16 is read through each failure's
/// command.
pub(in crate::commands) fn counted_sql(placed: bool) -> String {
    let (of, from) = match placed {
        true => ("f", "command_failure f"),
        false => (
            "c",
            "command_failure f CROSS JOIN command_run c ON c.id = f.command_id",
        ),
    };
    format!(
        "SELECT {of}.worktree, min({of}.started_ms), count(DISTINCT f.command_id) FROM {from}
         WHERE f.cause_key = ?2 AND {of}.project = ?1 AND {of}.started_ms < ?3
         GROUP BY {of}.worktree"
    )
}

/// Which failures of a cause in one worktree to read.
enum MetAsk<'a> {
    /// The oldest, which started at this time.
    Oldest(i64),
    /// The newest [`NEWEST`] that started before this time.
    Newest(i64),
    /// Those of one command, which started at this time.
    Of(&'a str, i64),
}

/// Failures of one cause in one worktree, oldest first, read along `command_failure_by_place`.
fn met(
    at: &At<'_>,
    (project, key, worktree): (&str, &str, &str),
    ask: MetAsk<'_>,
) -> rusqlite::Result<Vec<Met>> {
    let (start, order, when, command, limit) = match ask {
        MetAsk::Oldest(ms) => ("=", "ASC", ms, None, 1),
        MetAsk::Newest(before) => ("<", "DESC", before, None, NEWEST),
        MetAsk::Of(id, ms) => ("=", "ASC", ms, Some(id), -1),
    };
    let of = at.of();
    let mut statement = at.conn.prepare_cached(&format!(
        "SELECT c.worktree, c.started_ms, c.commit_id, c.filter, c.id, f.status, f.case_id,
           f.same_cause, f.same_cases, f.rerun, f.log, c.started_ms + c.whole_ns / 1000000,
           c.fastgate, {}
         FROM command_failure f CROSS JOIN command_run c ON c.id = f.command_id
         WHERE f.cause_key = ?2 AND {of}.project = ?1 AND {of}.worktree = ?3
           AND {of}.started_ms {start} ?4 AND (?5 IS NULL OR f.command_id = ?5)
         ORDER BY {of}.started_ms {order}, f.command_id {order}, f.rowid {order} LIMIT ?6",
        shown_columns("c", at.written)
    ))?;
    let args = params![project, key, worktree, when, command, limit];
    let mut out: Vec<Met> = statement
        .query_map(args, one)?
        .collect::<rusqlite::Result<_>>()?;
    if order == "DESC" {
        out.reverse();
    }
    Ok(out)
}

fn one(row: &rusqlite::Row<'_>) -> rusqlite::Result<Met> {
    let case: String = row.get(6)?;
    let mut cases = lines(row.get::<_, Option<String>>(8)?.as_deref());
    let mut count = row.get::<_, u32>(7)?;
    if !case.is_empty() {
        cases.insert(0, case);
        count = count.saturating_add(1);
    }
    Ok(Met {
        worktree: row.get(0)?,
        started_ms: row.get(1)?,
        commit: row.get(2)?,
        filter: row.get(3)?,
        by: ShownBy {
            command: row.get(4)?,
            fastgate: row.get(12)?,
            short_id: shown(row, 13)?,
        },
        status: row.get(5)?,
        cases,
        count,
        rerun: row.get(9)?,
        log: row.get(10)?,
        ended_ms: row.get(11)?,
    })
}

/// The first or last pass, as `order` says, of the same work as a failure, in project `?1`, that
/// started after `?2` and before `?3` in worktree `?4`: of target or command `?6`, run whole or
/// with the failure's filter `?5`. A reused pass counts, because the same inputs passed; a command
/// passes when it exits 0. It is read along the worktree's starts and stops at the first it finds,
/// so it costs that worktree's runs up to that pass, not the history. A store from before step 16
/// has no such index, and is read along what it has until this build's first write.
fn pass_sql(at: &At<'_>, order: &str) -> String {
    let along = if at.placed() {
        "INDEXED BY command_run_by_worktree"
    } else {
        ""
    };
    format!(
        "SELECT c.started_ms, c.commit_id FROM command_run c {along}
         WHERE c.worktree = ?4 AND c.started_ms > ?2 AND c.started_ms < ?3 AND c.project = ?1
           AND (c.filter IS NULL OR c.filter = ?5)
           AND ((c.exit = 0 AND c.command = ?6)
             OR EXISTS (SELECT 1 FROM command_target t
                        WHERE t.command_id = c.id AND t.target = ?6 AND t.status = 'passed')
             OR EXISTS (SELECT 1 FROM command_reused r
                        WHERE r.command_id = c.id AND r.target = ?6))
         ORDER BY c.started_ms {order} LIMIT 1"
    )
}

/// One cause with what its failures say of it.
fn told(at: &At<'_>, chosen: Chosen) -> rusqlite::Result<Seen> {
    let last = chosen.last();
    let mut seen = Seen {
        project: chosen.project.clone(),
        key: chosen.key.clone(),
        cause: chosen.cause.clone(),
        status: last.status.clone(),
        // A command dated ahead can be the one that met it first; the first one shown is then
        // meant.
        first_ms: chosen.first_ms.min(chosen.first.ended_ms),
        first_commit: None,
        last_ms: last.ended_ms,
        commands: chosen.commands,
        // The oldest failure still kept is the first there was only when it ended at that time.
        first: (chosen.first.ended_ms == chosen.first_ms).then(|| chosen.first.by.clone()),
        last: last.by.clone(),
        cases: Vec::new(),
        case_count: 0,
        rerun: None,
        log: None,
        places: Vec::new(),
    };
    if chosen.first.started_ms <= seen.first_ms {
        seen.first_commit.clone_from(&chosen.first.commit);
    }
    let of_last = MetAsk::Of(&last.by.command, last.started_ms);
    let work = (
        chosen.project.as_str(),
        chosen.key.as_str(),
        last.worktree.as_str(),
    );
    for m in met(at, work, of_last)? {
        seen.cases.extend(m.cases);
        seen.case_count = seen.case_count.saturating_add(m.count);
        seen.rerun = seen.rerun.take().or(m.rerun);
        seen.log = seen.log.take().or(m.log);
    }
    let target = chosen.cause.target.as_str();
    for here in &chosen.places {
        seen.places
            .push(place(at, (&chosen.project, target), &here.met)?);
    }
    Ok(seen)
}

/// How a worktree stands, from its newest failures, oldest first, and the passes of the same work:
/// how often a pass came between two of them, and the newest pass, before or after them.
fn place(at: &At<'_>, (project, target): (&str, &str), met: &[Met]) -> rusqlite::Result<Place> {
    let mut first = at.conn.prepare_cached(&pass_sql(at, "ASC"))?;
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
    let last = met.last();
    let mut newest = at.conn.prepare_cached(&pass_sql(at, "DESC"))?;
    let passed = match last {
        Some(last) => {
            let args = params![
                project,
                i64::MIN,
                at.before_ms,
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
