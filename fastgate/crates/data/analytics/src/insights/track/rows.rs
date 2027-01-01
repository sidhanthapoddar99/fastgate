//! The store's `suggestion` table: one row per project and suggestion key. A refresh or a person
//! reads a project's rows, moves them, and writes them back in one write transaction, so two
//! writers never lose each other's move.

use super::{Choice, Held, Named, Refresh, Set, SetBy, Source, Status, Tracked, Warned};
use super::{after_run, made, observe, observe_held, set, source};
use crate::commands::{SHOWN_COLUMNS, ShownBy, shown, shown_columns};
use crate::insights::Insight;
use crate::store::{HOLDERS_SCHEMA, IGNORED_SCHEMA, Reader, Store, TRACKED_SCHEMA};
use rusqlite::{Connection, Row, params};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::BTreeSet;

/// The columns [`write`] fills after the project.
const COLUMNS: &str = "key, first_ms, last_seen_ms, seen, missing, status, set_by, set_ms,
    set_fastgate, first_run, first_fastgate, last_run, last_fastgate, ignored, told";

/// The query [`entry`] reads, in a store at schema `written`, each holder with the short ID of its
/// command while the store keeps that.
fn select(written: u32) -> String {
    let (status, told) = match written < IGNORED_SCHEMA {
        true => (
            "CASE s.status WHEN 'dropped' THEN 'ignored' ELSE s.status END",
            "NULL, NULL",
        ),
        false => ("s.status", "s.ignored, s.told"),
    };
    let own = format!(
        "s.project, s.key, s.first_ms, s.last_seen_ms, s.seen, s.missing, {status},
        s.set_by, s.set_ms, {told}"
    );
    if written < HOLDERS_SCHEMA {
        let unknown = vec!["NULL"; 1 + 2 * HOLDER].join(", ");
        return format!("SELECT {own}, {unknown} FROM suggestion s");
    }
    format!(
        "SELECT {own}, s.set_fastgate, s.first_run, s.first_fastgate, {}, s.last_run,
           s.last_fastgate, {}
         FROM suggestion s LEFT JOIN command_run a ON a.id = s.first_run
           LEFT JOIN command_run b ON b.id = s.last_run",
        shown_columns("a", written),
        shown_columns("b", written)
    )
}

/// How many columns a holder has: its command, its version and its short ID's.
const HOLDER: usize = 2 + SHOWN_COLUMNS;

/// Records that `refresh` held `suggestions` and missed the project's other keys.
pub(crate) fn observed(
    tx: &Connection,
    project: &str,
    suggestions: &[Insight],
    refresh: &Refresh,
) -> rusqlite::Result<()> {
    move_all(tx, project, |tracked| {
        observe(tracked, suggestions, refresh);
    })
}

/// Records the findings that a look at the recorded runs `held`, and misses the others.
pub(crate) fn found(
    tx: &Connection,
    project: &str,
    held: Vec<Held>,
    refresh: &Refresh,
) -> rusqlite::Result<()> {
    let mine = |entry: &Tracked| source(&entry.key) == Some(Source::Finding);
    move_all(tx, project, |tracked| {
        observe_held(tracked, held, refresh, &mine);
    })
}

/// Records the warnings that a run gave, as [`after_run`] says.
pub(crate) fn said(
    tx: &Connection,
    project: &str,
    warned: &Warned,
    refresh: &Refresh,
) -> rusqlite::Result<()> {
    move_all(tx, project, |tracked| after_run(tracked, warned, refresh))
}

/// Sets the status of the entry `named` in `project` as a person chose; the entry it set, or `None`
/// when no entry has that id.
pub(crate) fn set_in(
    store: &mut Store,
    project: &str,
    named: Named<'_>,
    choice: Choice<'_>,
) -> fastgate_diag::Result<Option<Tracked>> {
    store.batch(|tx| {
        let mut entry = None;
        move_all(tx, project, |tracked| entry = set(tracked, named, choice))?;
        Ok(entry)
    })
}

/// Reads the project's rows, lets `moves` change them, and writes those that it changed. A row that
/// this fastgate does not make goes.
fn move_all(
    conn: &Connection,
    project: &str,
    moves: impl FnOnce(&mut Vec<Tracked>),
) -> rusqlite::Result<()> {
    let before = load(conn, IGNORED_SCHEMA, project)?;
    let mut after = before.clone();
    moves(&mut after);
    let mut stored = conn.prepare("SELECT key FROM suggestion WHERE project = ?1")?;
    let stored = stored.query_map([project], |row| row.get::<_, String>(0))?;
    let mut gone = stored.collect::<rusqlite::Result<BTreeSet<_>>>()?;
    for entry in &after {
        gone.remove(&entry.key);
        if !before.contains(entry) {
            write(conn, project, entry)?;
        }
    }
    let mut forget = conn.prepare("DELETE FROM suggestion WHERE project = ?1 AND key = ?2")?;
    for key in gone {
        forget.execute([project, &key])?;
    }
    Ok(())
}

/// The suggestions `project` follows, the most recently seen or set first. A store written before
/// the table existed follows none.
pub fn read(reader: &Reader, project: &str) -> fastgate_diag::Result<Vec<Tracked>> {
    let written = reader.schema().written;
    if written < TRACKED_SCHEMA {
        return Ok(Vec::new());
    }
    load(reader.connection(), written, project).map_err(read_error)
}

/// Every project's followed suggestions, by project, each list the most recently seen or set first.
pub fn read_all(reader: &Reader) -> fastgate_diag::Result<Vec<(String, Vec<Tracked>)>> {
    let written = reader.schema().written;
    if written < TRACKED_SCHEMA {
        return Ok(Vec::new());
    }
    let read = || -> rusqlite::Result<Vec<(String, Vec<Tracked>)>> {
        let sql = format!("{} ORDER BY s.project", select(written));
        let mut statement = reader.connection().prepare(&sql)?;
        let mut projects: Vec<(String, Vec<Tracked>)> = Vec::new();
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let project: String = row.get(0)?;
            let Some(entry) = entry(row)? else {
                continue;
            };
            match projects.last_mut() {
                Some((last, list)) if *last == project => list.push(entry),
                _ => projects.push((project, vec![entry])),
            }
        }
        for (_, list) in &mut projects {
            list.sort_by_key(|entry| std::cmp::Reverse(entry.touched()));
        }
        Ok(projects)
    };
    read().map_err(read_error)
}

/// The query for the rows of one project.
fn of_one(written: u32) -> String {
    format!("{} WHERE s.project = ?1", select(written))
}

fn load(conn: &Connection, written: u32, project: &str) -> rusqlite::Result<Vec<Tracked>> {
    let mut statement = conn.prepare(&of_one(written))?;
    let rows = statement.query_map([project], entry)?;
    let made = rows.filter_map(Result::transpose);
    let mut tracked = made.collect::<rusqlite::Result<Vec<_>>>()?;
    tracked.sort_by_key(|entry| std::cmp::Reverse(entry.touched()));
    Ok(tracked)
}

/// Writes the project's row of `entry`.
fn write(conn: &Connection, project: &str, entry: &Tracked) -> rusqlite::Result<()> {
    let sql = format!(
        "INSERT OR REPLACE INTO suggestion (project, {COLUMNS})
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)"
    );
    let set = entry.set.as_ref();
    let (first, last) = (entry.first.as_ref(), entry.last.as_ref());
    conn.prepare_cached(&sql)?.execute(params![
        project,
        entry.key,
        number(entry.first_ms),
        entry.last_seen_ms.map(number),
        number(entry.seen),
        entry.missing,
        entry.status.word(),
        set.map(|set| set.by.word()),
        set.map(|set| number(set.at_ms)),
        set.and_then(|set| set.fastgate.as_ref()),
        first.map(|holder| &holder.command),
        first.map(|holder| &holder.fastgate),
        last.map(|holder| &holder.command),
        last.map(|holder| &holder.fastgate),
        entry.ignored.as_ref().map(json).transpose()?,
        entry.told.as_ref().map(json).transpose()?,
    ])?;
    Ok(())
}

fn json(value: &impl Serialize) -> rusqlite::Result<String> {
    serde_json::to_string(value).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))
}

/// The record in the JSON of this column.
fn record<T: DeserializeOwned>(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<T>> {
    let text: Option<String> = row.get(column)?;
    text.map(|text| serde_json::from_str(&text))
        .transpose()
        .map_err(|e| {
            let kind = rusqlite::types::Type::Text;
            rusqlite::Error::FromSqlConversionFailure(column, kind, e.into())
        })
}

/// One row of [`select`]. `None` for a suggestion that this fastgate does not make. A word the
/// table's checks allow but this build does not know is an error, never a guess.
fn entry(row: &Row<'_>) -> rusqlite::Result<Option<Tracked>> {
    let key: String = row.get(1)?;
    if !made(&key) {
        return Ok(None);
    }
    let unknown = |column: usize, word: String| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            format!("`{word}` is not a word this fastgate knows").into(),
        )
    };
    let status: String = row.get(6)?;
    let status = Status::of_word(&status).ok_or_else(|| unknown(6, status))?;
    let by: Option<String> = row.get(7)?;
    let by = match by.as_deref() {
        None => None,
        Some("person") => Some(SetBy::Person),
        Some("fastgate") => Some(SetBy::Fastgate),
        Some(other) => return Err(unknown(7, other.to_owned())),
    };
    let (set_ms, set_fastgate): (Option<i64>, _) = (row.get(8)?, row.get(11)?);
    Ok(Some(Tracked {
        key,
        first_ms: count(row.get(2)?),
        last_seen_ms: row.get::<_, Option<i64>>(3)?.map(count),
        first: holder(row, 12)?,
        last: holder(row, 12 + HOLDER)?,
        seen: count(row.get(4)?),
        missing: row.get(5)?,
        status,
        set: by.zip(set_ms.map(count)).map(|(by, at_ms)| Set {
            by,
            at_ms,
            fastgate: set_fastgate,
        }),
        ignored: record(row, 9)?,
        told: record(row, 10)?,
    }))
}

/// The holder whose columns start at `at`, known when its command and its version are.
fn holder(row: &Row<'_>, at: usize) -> rusqlite::Result<Option<ShownBy>> {
    let known: (Option<String>, Option<String>) = (row.get(at)?, row.get(at + 1)?);
    let (Some(command), Some(fastgate)) = known else {
        return Ok(None);
    };
    Ok(Some(ShownBy {
        command,
        fastgate,
        short_id: shown(row, at + 2)?,
    }))
}

fn number(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn count(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn read_error(e: rusqlite::Error) -> Box<fastgate_diag::Diagnostic> {
    fastgate_diag::Diagnostic::error(
        &fastgate_diag::codes::home::STORE_OPEN,
        format!("reading the followed suggestions from the store failed: {e}"),
    )
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MIGRATIONS;

    /// A run reads these rows before it answers, so it must not walk a table that grows.
    #[test]
    fn the_rows_of_one_project_are_found_by_an_index() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        drop(Store::open_at(&path, MIGRATIONS).expect("open"));
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let sql = format!("EXPLAIN QUERY PLAN {}", of_one(IGNORED_SCHEMA));
        let mut plan = reader.connection().prepare(&sql).expect("plan");
        let steps = plan.query_map(["p"], |row| row.get::<_, String>(3));
        let steps: Vec<String> = (steps.expect("steps").collect::<Result<_, _>>()).expect("steps");
        let found = steps.iter().filter(|step| step.starts_with("SEARCH "));
        assert_eq!((found.count(), steps.len()), (3, 3), "{steps:?}");
    }
}
