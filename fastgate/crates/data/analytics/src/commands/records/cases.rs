//! Which cases each target of a command had, and which of them it did not prove.
//!
//! The run history keeps the names and times of a target's last runs only, and a day of filtered
//! runs drops them all. Runs with the same filter have the same cases, so the names are kept once
//! for all of them, as one short mark for each. A mark tells two cases apart and names neither:
//! the history's names say which case it is of.

use crate::store::RECORDS_SCHEMA;
use fastgate_base::hex;
use rusqlite::{Transaction, params};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// The bytes of a mark. The chance that any two of a million cases share one is 1 in 560.
const MARK: usize = 6;

/// The cases of one target in one run, or of one part of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
    pub project: String,
    /// The run, whose ID is its command's too.
    pub run: String,
    pub target: String,
    pub part: Option<String>,
    /// When the run ended, in milliseconds since the Unix epoch.
    pub ended_ms: i64,
    /// Whether these are all the cases it had to run. A run that was stopped can know less.
    pub whole: bool,
    /// The [`case_mark`] of each case that had to run. One that its test skips is not among them.
    pub cases: BTreeSet<u64>,
    /// Those of them with no pass at their first try: red ones, and those that never ran.
    pub unproved: BTreeSet<u64>,
}

/// What a case is known by in a list: the start of the hash of its name.
pub fn case_mark(case: &str) -> u64 {
    let hash = Sha256::digest(case.as_bytes());
    hash.iter()
        .take(MARK)
        .fold(0, |mark, byte| mark << 8 | u64::from(*byte))
}

/// The marks in their order, [`MARK`] bytes for each, the highest first.
fn packed(marks: &BTreeSet<u64>) -> Vec<u8> {
    let bytes = marks.iter().map(|mark| mark.to_be_bytes());
    bytes.flat_map(|b| b.into_iter().skip(8 - MARK)).collect()
}

pub(super) fn unpacked(bytes: &[u8]) -> Option<BTreeSet<u64>> {
    let marks = bytes.chunks(MARK).map(|mark| {
        let whole = mark.len() == MARK;
        whole.then(|| {
            mark.iter()
                .fold(0, |mark, byte| mark << 8 | u64::from(*byte))
        })
    });
    marks.collect()
}

/// What tells two lists apart, as a number that an export keeps.
fn digest(packed: &[u8]) -> i64 {
    hex::number(&Sha256::digest(packed).into())
}

pub(in crate::commands) fn insert(
    tx: &Transaction<'_>,
    listed: &Listed,
    known: u32,
) -> rusqlite::Result<()> {
    if known < RECORDS_SCHEMA {
        return Ok(());
    }
    let names = packed(&listed.cases);
    let list: i64 = tx
        .prepare_cached(
            "INSERT INTO case_list (project, digest, cases, last_ms, names)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (project, digest) DO UPDATE SET last_ms = max(last_ms, excluded.last_ms)
             RETURNING id",
        )?
        .query_row(
            params![
                listed.project,
                digest(&names),
                i64::try_from(listed.cases.len()).unwrap_or(i64::MAX),
                listed.ended_ms,
                names,
            ],
            |row| row.get(0),
        )?;
    tx.prepare_cached(
        "INSERT OR REPLACE INTO command_cases
           (command_id, project, target, part, ended_ms, list_id, whole, unproved)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        listed.run,
        listed.project,
        listed.target,
        listed.part.as_deref().unwrap_or_default(),
        listed.ended_ms,
        list,
        listed.whole,
        packed(&listed.unproved),
    ])?;
    Ok(())
}

/// Drops what is older than every kept command. A list is as new as its last use, so none goes
/// that a kept row names.
pub(in crate::commands) fn prune(tx: &Transaction<'_>, known: u32) -> rusqlite::Result<()> {
    if known < RECORDS_SCHEMA {
        return Ok(());
    }
    for (table, at) in [("command_cases", "ended_ms"), ("case_list", "last_ms")] {
        let oldest = "(SELECT min(started_ms) FROM command_run)";
        tx.execute(&format!("DELETE FROM {table} WHERE {at} < {oldest}"), [])?;
    }
    Ok(())
}
