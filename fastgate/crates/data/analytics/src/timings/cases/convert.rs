//! Turning the rows that older builds wrote, one per case and run, into packed values.
//!
//! A store can hold a million of them, so each run packs only some and the rest wait for the next
//! one. A packed target's rows stay where they are, unread, because deleting them costs more than
//! packing them did. When a pass finds nothing left to pack, the table goes as a whole, which
//! reads its pages once and writes almost none.

use super::write::CaseSets;
use crate::store::KEYED_CASE_ROWS;
use crate::timings::CaseRow;
use rusqlite::{OptionalExtension, Transaction, params};
use std::time::Duration;

/// How many rows one run packs, less than a tenth of a second of work, and how many targets of
/// runs it looks at for them.
const ROWS: usize = 32 << 10;
const LOOKS: usize = 4 << 10;

/// The `meta` key that holds the run and target the pass has come down to, as JSON.
const BOOKMARK: &str = "case_rows_packed_down_to";

/// One target of one run.
type Place = (String, String);

/// Packs the next of the older rows, from the newest run down.
pub(crate) fn pack_older_rows(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    pack_some(tx, ROWS)
}

/// [`pack_older_rows`], which ends with the target that brings it to `most` rows.
pub(super) fn pack_some(tx: &Transaction<'_>, most: usize) -> rusqlite::Result<()> {
    let started = bookmark(tx)?;
    let mut place = started.clone();
    let mut rows = 0;
    for _ in 0..LOOKS {
        let Some(next) = below(tx, place.as_ref())? else {
            return ended(tx, started.is_none(), place.is_some());
        };
        rows += pack_one(tx, &next)?;
        place = Some(next);
        if rows >= most {
            break;
        }
    }
    keep_bookmark(tx, place.as_ref())
}

/// The pass reached the end. One that also began at the top saw every row, so nothing is left to
/// pack and the table can go. After any other, the next pass looks from the top again, for what
/// an older build wrote meanwhile.
fn ended(tx: &Transaction<'_>, from_the_top: bool, any: bool) -> rusqlite::Result<()> {
    keep_bookmark(tx, None)?;
    if from_the_top && any {
        tx.execute_batch("DROP TABLE keyed_case_run;")?;
        tx.execute_batch(KEYED_CASE_ROWS)?;
    }
    Ok(())
}

/// The place just below `place` in the order of the table's key, or its last.
fn below(tx: &Transaction<'_>, place: Option<&Place>) -> rusqlite::Result<Option<Place>> {
    let read = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?));
    match place {
        Some((run, target)) => tx
            .prepare_cached(
                "SELECT run_id, target FROM keyed_case_run WHERE (run_id, target) < (?1, ?2)
                 ORDER BY run_id DESC, target DESC LIMIT 1",
            )?
            .query_row([run, target], read),
        None => tx
            .prepare_cached(
                "SELECT run_id, target FROM keyed_case_run
                 ORDER BY run_id DESC, target DESC LIMIT 1",
            )?
            .query_row([], read),
    }
    .optional()
}

/// Packs the rows of one place, unless they are packed. Returns how many it packed.
fn pack_one(tx: &Transaction<'_>, (run, target): &Place) -> rusqlite::Result<usize> {
    let packed: bool = tx
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM case_set WHERE run_id = ?1 AND target = ?2)")?
        .query_row([run, target], |row| row.get(0))?;
    if packed {
        return Ok(0);
    }
    let project: String = tx
        .prepare_cached("SELECT project FROM run WHERE id = ?1")?
        .query_row([run], |row| row.get(0))?;
    let rows = rows(tx, run, target)?;
    CaseSets::new(&rows).insert(tx, &project, run)?;
    Ok(rows.len())
}

fn rows(tx: &Transaction<'_>, run: &str, target: &str) -> rusqlite::Result<Vec<CaseRow>> {
    let ns = |ns: Option<i64>| ns.and_then(|ns| u64::try_from(ns).ok());
    tx.prepare_cached(
        "SELECT whole, case_key, case_id, attempt, status, duration_ns, cpu_ns, peak_bytes
         FROM keyed_case_run WHERE run_id = ?1 AND target = ?2",
    )?
    .query_map([run, target], |row| {
        Ok(CaseRow {
            target: target.to_owned(),
            whole: row.get(0)?,
            case_key: row.get(1)?,
            case_id: row.get(2)?,
            attempt: row.get(3)?,
            status: row.get(4)?,
            duration: ns(row.get(5)?).map(Duration::from_nanos),
            cpu: ns(row.get(6)?).map(Duration::from_nanos),
            peak_bytes: ns(row.get(7)?),
        })
    })?
    .collect()
}

fn bookmark(tx: &Transaction<'_>) -> rusqlite::Result<Option<Place>> {
    let text: Option<String> = tx
        .prepare_cached("SELECT value FROM meta WHERE key = ?1")?
        .query_row([BOOKMARK], |row| row.get(0))
        .optional()?;
    // One that cannot be read only starts the pass again.
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

fn keep_bookmark(tx: &Transaction<'_>, place: Option<&Place>) -> rusqlite::Result<()> {
    match place {
        Some(place) => tx
            .prepare_cached("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)")?
            .execute(params![BOOKMARK, serde_json::json!(place).to_string()])?,
        None => tx
            .prepare_cached("DELETE FROM meta WHERE key = ?1")?
            .execute([BOOKMARK])?,
    };
    Ok(())
}
