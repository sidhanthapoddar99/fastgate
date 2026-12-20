//! The store's `suggestion` table: one row per project and suggestion key. A refresh or a person
//! reads a project's rows, moves them, and writes them back in one write transaction, so two
//! writers never lose each other's move.

use super::{Named, SetBy, Status, Tracked, observe, set};
use crate::insights::Insight;
use crate::store::{Reader, Store, TRACKED_SCHEMA};
use rusqlite::{Connection, Row, params};

const COLUMNS: &str = "key, first_ms, last_seen_ms, seen, missing, status, set_by, set_ms";

/// Records that a refresh at `now` held `suggestions` and missed the project's other keys.
pub(crate) fn observed(
    store: &mut Store,
    project: &str,
    suggestions: &[Insight],
    now: u64,
) -> fastgate_diag::Result<()> {
    store.batch(|tx| {
        let mut tracked = load(tx, project)?;
        observe(&mut tracked, suggestions, now);
        replace(tx, project, &tracked)
    })
}

/// Sets the status of the suggestion `named` in `project` as a person's choice at `now`; the
/// entry it set, or `None` when no entry has that id.
pub(crate) fn set_in(
    store: &mut Store,
    project: &str,
    named: Named<'_>,
    status: Status,
    now: u64,
) -> fastgate_diag::Result<Option<Tracked>> {
    store.batch(|tx| {
        let mut tracked = load(tx, project)?;
        let entry = set(&mut tracked, named, status, now);
        if entry.is_some() {
            replace(tx, project, &tracked)?;
        }
        Ok(entry)
    })
}

/// The suggestions `project` follows, the most recently seen or set first. A store written before
/// the table existed follows none.
pub fn read(reader: &Reader, project: &str) -> fastgate_diag::Result<Vec<Tracked>> {
    if reader.schema().written < TRACKED_SCHEMA {
        return Ok(Vec::new());
    }
    load(reader.connection(), project).map_err(read_error)
}

/// Every project's followed suggestions, by project, each list the most recently seen or set first.
pub fn read_all(reader: &Reader) -> fastgate_diag::Result<Vec<(String, Vec<Tracked>)>> {
    if reader.schema().written < TRACKED_SCHEMA {
        return Ok(Vec::new());
    }
    let read = || -> rusqlite::Result<Vec<(String, Vec<Tracked>)>> {
        let sql = format!("SELECT project, {COLUMNS} FROM suggestion ORDER BY project");
        let mut statement = reader.connection().prepare(&sql)?;
        let mut projects: Vec<(String, Vec<Tracked>)> = Vec::new();
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let project: String = row.get(0)?;
            let entry = entry(row, 1)?;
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

fn load(conn: &Connection, project: &str) -> rusqlite::Result<Vec<Tracked>> {
    let sql = format!("SELECT {COLUMNS} FROM suggestion WHERE project = ?1");
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map([project], |row| entry(row, 0))?;
    let mut tracked = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    tracked.sort_by_key(|entry| std::cmp::Reverse(entry.touched()));
    Ok(tracked)
}

/// Writes `tracked` as the project's whole list: a key no longer in it is forgotten.
fn replace(conn: &Connection, project: &str, tracked: &[Tracked]) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM suggestion WHERE project = ?1", [project])?;
    let sql = format!(
        "INSERT INTO suggestion (project, {COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
    );
    let mut insert = conn.prepare(&sql)?;
    for entry in tracked {
        let (by, at) = entry.set.map(|(by, at)| (by.word(), at)).unzip();
        insert.execute(params![
            project,
            entry.key,
            number(entry.first_ms),
            entry.last_seen_ms.map(number),
            number(entry.seen),
            entry.missing,
            entry.status.word(),
            by,
            at.map(number),
        ])?;
    }
    Ok(())
}

/// One row from column `at` on. A word the table's checks allow but this build does not know is
/// an error, never a guess.
fn entry(row: &Row<'_>, at: usize) -> rusqlite::Result<Tracked> {
    let unknown = |column: usize, word: String| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            format!("`{word}` is not a word this fastgate knows").into(),
        )
    };
    let status: String = row.get(at + 5)?;
    let status = Status::of_word(&status).ok_or_else(|| unknown(at + 5, status))?;
    let by: Option<String> = row.get(at + 6)?;
    let by = match by.as_deref() {
        None => None,
        Some("person") => Some(SetBy::Person),
        Some("fastgate") => Some(SetBy::Fastgate),
        Some(other) => return Err(unknown(at + 6, other.to_owned())),
    };
    let set_ms: Option<i64> = row.get(at + 7)?;
    Ok(Tracked {
        key: row.get(at)?,
        first_ms: count(row.get(at + 1)?),
        last_seen_ms: row.get::<_, Option<i64>>(at + 2)?.map(count),
        seen: count(row.get(at + 3)?),
        missing: row.get(at + 4)?,
        status,
        set: by.zip(set_ms.map(count)),
    })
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
