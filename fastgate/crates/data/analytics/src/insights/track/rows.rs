//! The store's `suggestion` table: one row per project and suggestion key. A refresh or a person
//! reads a project's rows, moves them, and writes them back in one write transaction, so two
//! writers never lose each other's move.

use super::{Named, Refresh, Set, SetBy, Status, Tracked, observe, set};
use crate::commands::{SHOWN_COLUMNS, ShownBy, shown, shown_columns};
use crate::insights::{Insight, RETIRED};
use crate::store::{HOLDERS_SCHEMA, Reader, Store, TRACKED_SCHEMA};
use rusqlite::{Connection, Row, params};

/// The columns [`replace`] writes after the project.
const COLUMNS: &str = "key, first_ms, last_seen_ms, seen, missing, status, set_by, set_ms,
    set_fastgate, first_run, first_fastgate, last_run, last_fastgate";

/// Only replace the rows we read. The first parameter is the retired code in both queries.
const VISIBLE: &str = "key NOT GLOB (?1 || ':*')";

/// The query [`entry`] reads, in a store at schema `written`, each holder with the short ID of its
/// command while the store keeps that.
fn select(written: u32) -> String {
    let own = "s.project, s.key, s.first_ms, s.last_seen_ms, s.seen, s.missing, s.status,
        s.set_by, s.set_ms";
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
    let mut tracked = load(tx, HOLDERS_SCHEMA, project)?;
    observe(&mut tracked, suggestions, refresh);
    replace(tx, project, &tracked)
}

/// Sets the status of the suggestion `named` in `project` as a person's choice at `now` with the
/// version `fastgate`; the entry it set, or `None` when no entry has that id.
pub(crate) fn set_in(
    store: &mut Store,
    project: &str,
    named: Named<'_>,
    status: Status,
    now: (u64, &str),
) -> fastgate_diag::Result<Option<Tracked>> {
    if let Named::Key(key) = named
        && super::parts(key).is_some_and(|parts| parts.code == RETIRED)
    {
        return Ok(None);
    }
    store.batch(|tx| {
        let mut tracked = load(tx, HOLDERS_SCHEMA, project)?;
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
        let sql = format!("{} WHERE {VISIBLE} ORDER BY s.project", select(written));
        let mut statement = reader.connection().prepare(&sql)?;
        let mut projects: Vec<(String, Vec<Tracked>)> = Vec::new();
        let mut rows = statement.query([RETIRED])?;
        while let Some(row) = rows.next()? {
            let project: String = row.get(0)?;
            let entry = entry(row)?;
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

fn load(conn: &Connection, written: u32, project: &str) -> rusqlite::Result<Vec<Tracked>> {
    let sql = format!("{} WHERE s.project = ?2 AND {VISIBLE}", select(written));
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map([RETIRED, project], entry)?;
    let mut tracked = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    tracked.sort_by_key(|entry| std::cmp::Reverse(entry.touched()));
    Ok(tracked)
}

/// Replaces the project's visible rows, forgetting keys no longer in the list.
fn replace(conn: &Connection, project: &str, tracked: &[Tracked]) -> rusqlite::Result<()> {
    let delete = format!("DELETE FROM suggestion WHERE project = ?2 AND {VISIBLE}");
    conn.execute(&delete, [RETIRED, project])?;
    let sql = format!(
        "INSERT INTO suggestion (project, {COLUMNS})
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"
    );
    let mut insert = conn.prepare(&sql)?;
    for entry in tracked {
        let set = entry.set.as_ref();
        let (first, last) = (entry.first.as_ref(), entry.last.as_ref());
        insert.execute(params![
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
        ])?;
    }
    Ok(())
}

/// One row of [`select`]. A word the table's checks allow but this build does not know is an
/// error, never a guess.
fn entry(row: &Row<'_>) -> rusqlite::Result<Tracked> {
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
    let (set_ms, set_fastgate): (Option<i64>, _) = (row.get(8)?, row.get(9)?);
    Ok(Tracked {
        key: row.get(1)?,
        first_ms: count(row.get(2)?),
        last_seen_ms: row.get::<_, Option<i64>>(3)?.map(count),
        first: holder(row, 10)?,
        last: holder(row, 10 + HOLDER)?,
        seen: count(row.get(4)?),
        missing: row.get(5)?,
        status,
        set: by.zip(set_ms.map(count)).map(|(by, at_ms)| Set {
            by,
            at_ms,
            fastgate: set_fastgate,
        }),
    })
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
