//! Every command of a stretch of time, whole, for a reader that adds them up itself.

use super::recent::{columns, command, whole};
use crate::Reader;
use crate::commands::Command;
use crate::store::COMMANDS_SCHEMA;
use fastgate_diag::{Diagnostic, codes::home as code};
use rusqlite::{Connection, OptionalExtension, params};

/// The commands that started from the first of these milliseconds on and before the second, oldest
/// first: those of one project, or every one.
pub fn started_in(
    reader: &Reader,
    project: Option<&str>,
    (from_ms, until_ms): (i64, i64),
) -> fastgate_diag::Result<Vec<Command>> {
    asked(reader, Vec::new(), |conn, written| {
        let cols = columns(written);
        let mut found = match project {
            Some(project) => {
                let mut statement = conn.prepare(&format!(
                    "SELECT {cols} FROM command_run c
                     WHERE c.project = ?3 AND c.started_ms >= ?1 AND c.started_ms < ?2
                     ORDER BY c.started_ms"
                ))?;
                statement
                    .query_map(params![from_ms, until_ms, project], command)?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            }
            None => {
                let mut statement = conn.prepare(&format!(
                    "SELECT {cols} FROM command_run c
                     WHERE c.started_ms >= ?1 AND c.started_ms < ?2
                     ORDER BY c.started_ms"
                ))?;
                statement
                    .query_map(params![from_ms, until_ms], command)?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            }
        };
        // The index already orders by start, so this only breaks ties on equal starts.
        found.sort_by(|a, b| {
            a.started_ms
                .cmp(&b.started_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        whole(conn, written, found)
    })
}

/// Every project that has a kept command, in the order of their IDs.
pub fn projects(reader: &Reader) -> fastgate_diag::Result<Vec<String>> {
    asked(reader, Vec::new(), |conn, _| {
        let mut statement = conn.prepare("SELECT DISTINCT project FROM command_run ORDER BY 1")?;
        let found = statement.query_map([], |row| row.get(0))?;
        found.collect()
    })
}

/// When the first kept command of this version of fastgate started.
pub fn first_of_version(reader: &Reader, version: &str) -> fastgate_diag::Result<Option<i64>> {
    asked(reader, None, |conn, _| {
        let sql = "SELECT min(started_ms) FROM command_run WHERE fastgate = ?1";
        conn.query_row(sql, [version], |row| row.get(0))
    })
}

/// When the last kept command ended, which is as late as an export from another machine knows.
pub fn newest_end(reader: &Reader) -> fastgate_diag::Result<Option<i64>> {
    asked(reader, None, |conn, _| {
        let sql = "SELECT max(started_ms + whole_ns / 1000000) FROM command_run";
        conn.query_row(sql, [], |row| row.get(0))
    })
}

/// The project the newest command in `worktree` belonged to, for one that failed before it could
/// read its own.
pub fn project_of(reader: &Reader, worktree: &str) -> fastgate_diag::Result<Option<String>> {
    asked(reader, None, |conn, _| {
        let sql =
            "SELECT project FROM command_run WHERE worktree = ?1 ORDER BY started_ms DESC LIMIT 1";
        conn.query_row(sql, [worktree], |row| row.get(0)).optional()
    })
}

/// What `read` finds in one snapshot, given the store's schema; `none` for a store that keeps no
/// commands yet.
pub(super) fn asked<T>(
    reader: &Reader,
    none: T,
    read: impl FnOnce(&Connection, u32) -> rusqlite::Result<T>,
) -> fastgate_diag::Result<T> {
    let written = reader.schema().written;
    if written < COMMANDS_SCHEMA {
        return Ok(none);
    }
    reader.in_one_snapshot(|reader| {
        read(reader.connection(), written).map_err(|e| {
            let cause = format!("reading the kept runs failed: {e}");
            Diagnostic::error(&code::STORE_OPEN, cause).boxed()
        })
    })
}
