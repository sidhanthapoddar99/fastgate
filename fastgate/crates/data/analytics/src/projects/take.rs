//! Taking a project out of the store. A removal is many short writes with a pause after each, so
//! a run that ends meanwhile keeps its own rows at once. Stopped between two writes, it leaves
//! rows that the next removal of the project finds and takes. It takes the rows that were there when
//! it began, so a run that ends later keeps its own, also when the removal is finished another day.

use super::{Belongs, TABLES, unknown};
use crate::Store;
use fastgate_diag::{Diagnostic, codes::home as code};
use rusqlite::{ToSql, Transaction, params};
use std::time::{Duration, Instant};

/// How long one write may hold the store. The number of rows follows it up and down, because the
/// disk and the size of a row set how many fit.
const ONE_WRITE: Duration = Duration::from_millis(10);
/// The rows of the first write, few enough for the slowest table on a slow disk.
const FIRST: u32 = 16;
const MOST: u32 = 4096;

/// An error when this build can take no project out of the store: it can not write it, or a newer
/// build added tables. Ask before anything else of a project goes, so that it stays whole.
pub fn removable(store: &mut Store) -> fastgate_diag::Result<()> {
    known_keys(store).map(drop)
}

/// Takes the rows of `project` out of the store that were there at `began_ms`, and says whether all
/// of them are gone. It stops at `until`. The file keeps its size: the housekeeping of a
/// later run gives the empty room back, because that holds the store longer than any write here.
pub fn take(
    store: &mut Store,
    project: &str,
    began_ms: i64,
    until: Option<Instant>,
) -> fastgate_diag::Result<bool> {
    // Asked again, because a newer build can have come since.
    let keys = known_keys(store)?;
    for ((table, belongs), key) in TABLES.into_iter().zip(keys) {
        let Some(sql) = deletion(table, belongs, &key) else {
            continue;
        };
        let mut most = FIRST;
        loop {
            if until.is_some_and(|until| Instant::now() >= until) {
                return Ok(false);
            }
            let (gone, held) = one_write(store, &sql, params![project, began_ms, most])?;
            if gone == 0 {
                break;
            }
            most = next(most, held);
            // SQLite wakes a waiting writer by its clock and keeps no order among them, so without
            // a pause this loop would take the store again before the other one looks.
            std::thread::sleep(held.clamp(Duration::from_millis(1), ONE_WRITE * 2));
        }
    }
    Ok(true)
}

/// The [`keys`] of the tables, or an error when there are others that this build does not know.
fn known_keys(store: &mut Store) -> fastgate_diag::Result<Vec<String>> {
    let (newer, keys) = store.batch(|tx| Ok((unknown(tx)?, keys(tx)?)))?;
    if newer.is_empty() {
        return Ok(keys);
    }
    let why = format!(
        "a newer fastgate added {} to the store, and this one can not tell what they hold of a \
         project, so it removes none",
        newer.join(", ")
    );
    Err(Diagnostic::error(&code::NEWER_STORE, why).boxed())
}

/// Deletes some rows, and says how many went and how long the store was held for it.
fn one_write(
    store: &mut Store,
    sql: &str,
    which: &[&dyn ToSql],
) -> fastgate_diag::Result<(usize, Duration)> {
    let mut held = Instant::now();
    let gone = store.batch(|tx| {
        held = Instant::now();
        tx.prepare_cached(sql)?.execute(which)
    })?;
    Ok((gone, held.elapsed()))
}

/// Half as many rows after a write that took too long, twice as many after one with much room.
fn next(most: u32, held: Duration) -> u32 {
    if held > ONE_WRITE {
        (most / 2).max(1)
    } else if held < ONE_WRITE / 3 {
        (most * 2).min(MOST)
    } else {
        most
    }
}

/// The statement that deletes at most `?3` rows of project `?1` from a table with this key.
fn deletion(table: &str, belongs: Belongs, key: &str) -> Option<String> {
    let condition = belongs.of_project()?;
    Some(format!(
        "DELETE FROM {table} WHERE ({key}) IN (SELECT {key} FROM {table} WHERE {condition} LIMIT ?3)"
    ))
}

/// What names one row of each table, in the list's order: its primary key where the table has no
/// row number.
fn keys(tx: &Transaction<'_>) -> rusqlite::Result<Vec<String>> {
    let mut read = tx.prepare(
        "SELECT CASE WHEN wr THEN (SELECT group_concat(name, ', ') FROM pragma_table_info(?1)
           WHERE pk > 0) ELSE 'rowid' END
         FROM pragma_table_list(?1) WHERE schema = 'main'",
    )?;
    TABLES
        .iter()
        .map(|(table, _)| read.query_row([table], |row| row.get(0)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_number_of_rows_follows_how_long_a_write_took() {
        assert_eq!(next(64, ONE_WRITE * 2), 32);
        assert_eq!(next(1, ONE_WRITE * 2), 1);
        assert_eq!(next(64, ONE_WRITE / 2), 64);
        assert_eq!(next(64, Duration::ZERO), 128);
        assert_eq!(next(MOST, Duration::ZERO), MOST);
    }
}
