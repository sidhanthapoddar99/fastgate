//! The newest commands of one project, and the newest one of each checkout.

use super::period::asked;
use super::recent::{columns, command, recent, whole};
use super::window::list;
use super::{Listing, today};
use crate::Reader;
use crate::commands::Command;
use crate::store::{COMMANDS_SCHEMA, SUMMARIES_SCHEMA};
use rusqlite::{Connection, params};

/// The newest commands `listing` names, of those that started before today ends at `now_ms`,
/// newest first. `None` for a store that keeps no commands yet.
pub fn newest(
    reader: &Reader,
    now_ms: i64,
    listing: Listing<'_>,
) -> fastgate_diag::Result<Option<Vec<Command>>> {
    kept(reader, COMMANDS_SCHEMA, |conn, written| {
        let before_ms = today(conn, now_ms)?.ends_ms;
        recent(conn, written, listing, before_ms)
    })
}

/// The newest command of each checkout, newest first, without those of the projects `without`. A
/// project's newest command is the first of its own. `None` for a store that keeps no commands
/// yet, or that has no index of its checkouts until this build's first write.
pub fn newest_of_checkouts(
    reader: &Reader,
    now_ms: i64,
    without: &[String],
) -> fastgate_diag::Result<Option<Vec<Command>>> {
    kept(reader, SUMMARIES_SCHEMA, |conn, written| {
        let before_ms = today(conn, now_ms)?.ends_ms;
        // From one checkout to the next along the index, so no other command is read.
        let mut statement = conn.prepare(&format!(
            "WITH RECURSIVE checkout(tree) AS (
               SELECT min(worktree) FROM command_run
               UNION ALL
               SELECT (SELECT min(worktree) FROM command_run WHERE worktree > tree)
               FROM checkout WHERE tree IS NOT NULL)
             SELECT {} FROM checkout JOIN command_run c ON c.id = (
               SELECT n.id FROM command_run n INDEXED BY command_run_by_worktree
               WHERE n.worktree = tree AND n.started_ms < ?1
               ORDER BY n.started_ms DESC, n.id DESC LIMIT 1)
             WHERE c.project NOT IN (SELECT value FROM json_each(?2))
             ORDER BY c.started_ms DESC, c.id DESC",
            columns(written)
        ))?;
        let found = statement
            .query_map(params![before_ms, list(without)], command)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        whole(conn, written, found)
    })
}

/// What `read` finds, or `None` in a store that an older fastgate wrote before step `least`.
fn kept<T>(
    reader: &Reader,
    least: u32,
    read: impl FnOnce(&Connection, u32) -> rusqlite::Result<T>,
) -> fastgate_diag::Result<Option<T>> {
    asked(reader, None, |conn, written| {
        (written >= least).then(|| read(conn, written)).transpose()
    })
}
