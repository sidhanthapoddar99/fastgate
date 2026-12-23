//! What the store holds of each project. One list says how every table belongs to a project, and
//! the counts, the removal and the test of the schema all read it, so a table that a later step
//! adds can not be forgotten by one of them.

mod daily;
mod take;
#[cfg(test)]
mod tests;

pub use daily::{looked_today, note_look};
pub use take::take;

use crate::Reader;
use fastgate_diag::{Diagnostic, codes::home as code};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, BTreeSet};

/// How the rows of a table belong to a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Belongs {
    /// Their column `project` names it.
    Named,
    /// Their `column` names a row of the table `of` by its `key`, and that row belongs to one.
    Under {
        column: &'static str,
        of: &'static str,
        key: &'static str,
    },
    /// To none, and why they may stay when a project goes.
    Shared(&'static str),
}

/// Every table, in the order in which a removal takes a project's rows out.
///
/// The queue of the sums goes first, because each command that ends adds the queued ones to the
/// sums, and a project whose sums are gone would come back to them. Rows that belong to another
/// table's go with it, but for the names of the test cases: one target can have so many that they
/// would hold the store for long.
pub const TABLES: [(&str, Belongs); 31] = [
    ("command_unsummed", under("id", "command_run", "id")),
    ("hour_sum", Belongs::Named),
    ("day_command", Belongs::Named),
    ("day_whole_spread", Belongs::Named),
    ("target_day", Belongs::Named),
    ("target_full_spread", Belongs::Named),
    ("day_total", Belongs::Named),
    ("session_project", Belongs::Named),
    ("suggestion", Belongs::Named),
    ("native_timing", Belongs::Named),
    ("cache_hit", Belongs::Named),
    ("run", Belongs::Named),
    ("target_run", under("run_id", "run", "id")),
    ("case_run", under("run_id", "run", "id")),
    ("keyed_case_run", under("run_id", "run", "id")),
    ("case_set", under("run_id", "run", "id")),
    ("case_name", under("group_id", "case_group", "id")),
    ("case_group", Belongs::Named),
    ("command_run", Belongs::Named),
    ("command_target", under("command_id", "command_run", "id")),
    ("command_reused", under("command_id", "command_run", "id")),
    ("command_failure", under("command_id", "command_run", "id")),
    ("failure_cause", Belongs::Named),
    ("command_day", Belongs::Shared("the days that have runs")),
    ("disk_last", Belongs::Shared("a disk's own counter")),
    ("disk_day", Belongs::Shared("what a disk wrote in a day")),
    (
        "session_day",
        Belongs::Shared("the sessions of a day by who started them, with no project in it"),
    ),
    (
        "session_state",
        Belongs::Shared("where a session stands over all its projects"),
    ),
    (
        "starter_spread",
        Belongs::Shared("the times of a day by who started the runs, with no project in it"),
    ),
    (
        "engine_digest",
        Belongs::Shared("the digest of a container engine's program"),
    ),
    ("meta", Belongs::Shared("the store's own notes")),
];

const fn under(column: &'static str, of: &'static str, key: &'static str) -> Belongs {
    Belongs::Under { column, of, key }
}

impl Belongs {
    /// The condition that finds the rows of project `?1`.
    fn of_project(self) -> Option<String> {
        match self {
            Self::Named => Some("project = ?1".to_owned()),
            Self::Under { column, of, key } => Some(format!(
                "{column} IN (SELECT {key} FROM {of} WHERE project = ?1)"
            )),
            Self::Shared(_) => None,
        }
    }
}

/// What the store holds of one project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stored {
    /// Its kept commands.
    pub runs: u64,
    /// When the newest kept run started.
    pub last_ms: Option<i64>,
    /// Every checkout that a run was in, with the newest kept run there.
    pub checkouts: BTreeMap<String, Option<i64>>,
}

/// What the store holds of every project it names.
pub fn stored(reader: &Reader) -> fastgate_diag::Result<BTreeMap<String, Stored>> {
    reader.in_one_snapshot(|reader| read(reader.connection()).map_err(|e| unread(&e)))
}

fn read(conn: &Connection) -> rusqlite::Result<BTreeMap<String, Stored>> {
    let present = present(conn)?;
    let mut found: BTreeMap<String, Stored> = BTreeMap::new();
    for (table, belongs) in TABLES {
        if belongs == Belongs::Named && present.contains(table) {
            let mut names = conn.prepare(&format!("SELECT DISTINCT project FROM {table}"))?;
            for name in names.query_map([], |row| row.get(0))? {
                found.entry(name?).or_default();
            }
        }
    }
    for (table, started) in [
        ("command_run", "max(started_ms)"),
        ("run", "max(started_ms)"),
        ("day_total", "NULL"),
        ("target_day", "NULL"),
    ] {
        if !present.contains(table) {
            continue;
        }
        let sql = format!(
            "SELECT project, worktree, count(*), {started} FROM {table} GROUP BY project, worktree"
        );
        let mut rows = conn.prepare(&sql)?;
        let mut rows = rows.query([])?;
        while let Some(row) = rows.next()? {
            let of = found.entry(row.get(0)?).or_default();
            let last: Option<i64> = row.get(3)?;
            if table == "command_run" {
                of.runs += row.get::<_, u64>(2)?;
            }
            of.last_ms = of.last_ms.max(last);
            // A checkout that the store can not name is one all the same.
            let place: Option<String> = row.get(1)?;
            let there = of.checkouts.entry(place.unwrap_or_default()).or_default();
            *there = (*there).max(last);
        }
    }
    Ok(found)
}

/// How many rows each table holds of `project`, without the tables that hold none.
pub fn rows(reader: &Reader, project: &str) -> fastgate_diag::Result<BTreeMap<&'static str, u64>> {
    let conn = reader.connection();
    let count = || -> rusqlite::Result<BTreeMap<&'static str, u64>> {
        let present = present(conn)?;
        let mut counts = BTreeMap::new();
        for (table, belongs) in TABLES {
            let Some(condition) = belongs.of_project().filter(|_| present.contains(table)) else {
                continue;
            };
            let sql = format!("SELECT count(*) FROM {table} WHERE {condition}");
            let n: u64 = conn.query_row(&sql, params![project], |row| row.get(0))?;
            if n > 0 {
                counts.insert(table, n);
            }
        }
        Ok(counts)
    };
    count().map_err(|e| unread(&e))
}

/// The tables of the store as it is.
fn present(conn: &Connection) -> rusqlite::Result<BTreeSet<String>> {
    let sql = "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'";
    conn.prepare(sql)?
        .query_map([], |row| row.get(0))?
        .collect()
}

/// The tables that this build does not know: a newer build made them, so only that one can tell
/// whether a project has rows in them.
fn unknown(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let known: BTreeSet<&str> = TABLES.iter().map(|(table, _)| *table).collect();
    let present = present(conn)?;
    Ok(present
        .into_iter()
        .filter(|table| !known.contains(table.as_str()))
        .collect())
}

fn unread(e: &rusqlite::Error) -> Box<Diagnostic> {
    let why = format!("what the store holds of each project could not be read: {e}");
    Diagnostic::error(&code::STORE_OPEN, why).boxed()
}
