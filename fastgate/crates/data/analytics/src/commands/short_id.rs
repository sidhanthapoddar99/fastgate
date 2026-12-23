//! The short ID of a kept command: what a person copies from the live view and an agent asks
//! about, and how a command is found by it, by its internal ID or by the name of its log folder.
//!
//! An older build knows no short IDs, so what it writes has none, and neither has what a store kept
//! from before them. Each command that this build keeps gives some of those theirs. A reader works
//! a missing one out by the same function, so an answer never depends on how far that came.

use super::Command;
use super::read::{columns, command, whole};
use crate::store::{COMMANDS_SCHEMA, SHORT_ID_SCHEMA};
use crate::{Reader, Store};
use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, codes::home as code};
use rusqlite::types::ToSql;
use rusqlite::{Connection, Row, Transaction, params};
use sha2::{Digest, Sha256};

/// How many characters a short ID has.
pub const SHORT_ID_LEN: usize = 12;
/// How many of its first characters are enough to ask for a command.
pub const SHORT_ID_LEAST: usize = 6;

/// How many commands one write gives their short ID, so it takes some milliseconds and no more.
pub(super) const AT_ONCE: u32 = 2000;

/// The columns [`of_row`] reads, of `command_run`.
const HASHED: &str = "project, started_ms, command, args, id";

impl Command {
    /// The short ID the store gives this command.
    pub fn made_short_id(&self) -> String {
        let args = self.args_text();
        let (project, id) = (&self.project, &self.id);
        made(project, self.started_ms, &self.command, args.as_deref(), id)
    }

    /// Its arguments as the store keeps them.
    pub(super) fn args_text(&self) -> Option<String> {
        let args = self.args.as_ref()?;
        Some(serde_json::json!(args).to_string())
    }
}

/// The first characters of a hash over what names a command. The internal ID is one of a kind, so
/// two commands of one project that start in the same millisecond still differ.
pub(super) fn made(
    project: &str,
    started_ms: i64,
    command: &str,
    args: Option<&str>,
    id: &str,
) -> String {
    let mut digest = Sha256::new();
    // The length of each field keeps two different splits of one text apart.
    for field in [
        project,
        &started_ms.to_string(),
        command,
        args.unwrap_or(""),
        id,
    ] {
        digest.update((field.len() as u64).to_le_bytes());
        digest.update(field);
    }
    fastgate_base::hex::encode(&digest.finalize()[..SHORT_ID_LEN / 2])
}

/// The short ID of a row that starts with the columns [`HASHED`] names.
fn of_row(row: &Row<'_>) -> rusqlite::Result<String> {
    let (project, command, id): (String, String, String) = (row.get(0)?, row.get(2)?, row.get(4)?);
    let args: Option<String> = row.get(3)?;
    Ok(made(&project, row.get(1)?, &command, args.as_deref(), &id))
}

/// Gives the newest `most` of the kept commands without a short ID their own: those from before the
/// column and those an older build wrote since. The rest wait for later writes, because a write
/// holds the store for every other run.
pub(super) fn fill(tx: &Transaction<'_>, most: u32) -> rusqlite::Result<()> {
    let missing: Vec<(i64, String)> = tx
        .prepare_cached(&format!(
            "SELECT {HASHED}, rowid FROM command_run WHERE short_id IS NULL
             ORDER BY rowid DESC LIMIT ?1"
        ))?
        .query_map([most], |row| Ok((row.get(5)?, of_row(row)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut write = tx.prepare_cached("UPDATE command_run SET short_id = ?2 WHERE rowid = ?1")?;
    for (rowid, short_id) in missing {
        write.execute(params![rowid, short_id])?;
    }
    Ok(())
}

/// As [`fill`], for every command, in a private copy of a store that no other program waits for.
pub(crate) fn fill_all(store: &mut Store) -> fastgate_diag::Result<()> {
    match store.known() >= SHORT_ID_SCHEMA {
        true => store.batch(|tx| fill(tx, u32::MAX)),
        false => Ok(()),
    }
}

/// The commands `asked` may mean, newest first: those whose short ID starts with it, when it has
/// at least [`SHORT_ID_LEAST`] characters, the one whose internal ID it is, or the one whose log
/// folder has that name.
pub fn find(reader: &Reader, asked: &str) -> fastgate_diag::Result<Vec<Command>> {
    let written = reader.schema().written;
    if written < COMMANDS_SCHEMA {
        return Ok(Vec::new());
    }
    reader.in_one_snapshot(|reader| {
        found(reader.connection(), written, asked).map_err(|e| {
            let cause = format!("looking for a kept run failed: {e}");
            Diagnostic::error(&code::STORE_OPEN, cause).boxed()
        })
    })
}

fn found(conn: &Connection, written: u32, asked: &str) -> rusqlite::Result<Vec<Command>> {
    let mut ids = by_short_id(conn, written, &asked.to_ascii_lowercase())?;
    ids.extend(strings(
        conn,
        "SELECT id FROM command_run WHERE id = ?1",
        &[&asked],
    )?);
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() && written >= SHORT_ID_SCHEMA && may_be_a_folder(asked) {
        // The report is a file in the folder. A Windows path has the other separator.
        let folder = "SELECT id FROM command_run
           WHERE substr(replace(report, char(92), '/'), -length(?1)) = ?1";
        ids = strings(conn, folder, &[&format!("/{asked}/report.json")])?;
    }
    let mut one = conn.prepare(&format!(
        "SELECT {} FROM command_run c WHERE c.id = ?1",
        columns(written)
    ))?;
    let mut commands = ids
        .iter()
        .map(|id| one.query_row([id], command))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    commands.sort_by(|a, b| (b.started_ms, &b.id).cmp(&(a.started_ms, &a.id)));
    whole(conn, written, commands)
}

/// Whether `asked` can name a run's log folder, which a scan of every command looks for. Such a
/// name is an internal ID, one name with dashes in it, so plain hexadecimal text never is one.
fn may_be_a_folder(asked: &str) -> bool {
    asked.contains('-') && RunId::new(asked).is_ok()
}

/// Whether `asked` can only be a short ID or the start of one.
pub fn is_short_id(asked: &str) -> bool {
    !asked.is_empty() && asked.len() <= SHORT_ID_LEN && asked.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The internal IDs of the commands whose short ID starts with `start`.
fn by_short_id(conn: &Connection, written: u32, start: &str) -> rusqlite::Result<Vec<String>> {
    if !is_short_id(start) || start.len() < SHORT_ID_LEAST {
        return Ok(Vec::new());
    }
    let stored = written >= SHORT_ID_SCHEMA;
    let mut ids = match stored {
        // `g` follows every hexadecimal digit, so this is the range of what starts with it.
        true => strings(
            conn,
            "SELECT id FROM command_run WHERE short_id >= ?1 AND short_id < ?1 || 'g'",
            &[&start],
        )?,
        false => Vec::new(),
    };
    let missing = match stored {
        true => "short_id IS NULL",
        false => "1",
    };
    let mut statement =
        conn.prepare(&format!("SELECT {HASHED} FROM command_run WHERE {missing}"))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        if of_row(row)?.starts_with(start) {
            ids.push(row.get(4)?);
        }
    }
    Ok(ids)
}

fn strings(conn: &Connection, sql: &str, args: &[&dyn ToSql]) -> rusqlite::Result<Vec<String>> {
    conn.prepare(sql)?
        .query_map(args, |row| row.get(0))?
        .collect()
}
