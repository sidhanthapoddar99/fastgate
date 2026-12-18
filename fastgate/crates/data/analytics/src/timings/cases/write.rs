//! Writing the cases of one run, one packed value per target.

use super::names;
use super::pack::{Attempt, pack, unpack};
use crate::timings::CaseRow;
use rusqlite::{Transaction, params};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// A target keeps the names its runs use. One with more than twice as many as its largest run has
/// cases, and this many more, drops those no kept run uses.
const SPARE_NAMES: usize = 256;

/// The cases of a run, by target.
pub(crate) struct CaseSets<'a>(BTreeMap<&'a str, Vec<&'a CaseRow>>);

impl<'a> CaseSets<'a> {
    pub(crate) fn new(cases: &'a [CaseRow]) -> Self {
        let mut sets = BTreeMap::<_, Vec<_>>::new();
        for case in cases {
            sets.entry(case.target.as_str()).or_default().push(case);
        }
        Self(sets)
    }

    /// Writes the run's cases. Its `run` row is written already.
    pub(crate) fn insert(
        &self,
        tx: &Transaction<'_>,
        project: &str,
        run_id: &str,
    ) -> rusqlite::Result<()> {
        for (target, rows) in &self.0 {
            let group = group(tx, project, target)?;
            let numbers = numbers(tx, group, rows)?;
            insert_set(tx, (run_id, target, group), rows, &numbers)?;
        }
        Ok(())
    }

    /// Drops the names that no kept run of these targets uses any more, once they are many.
    pub(crate) fn sweep_names(&self, tx: &Transaction<'_>, project: &str) -> rusqlite::Result<()> {
        for target in self.0.keys() {
            sweep(tx, group(tx, project, target)?)?;
        }
        Ok(())
    }
}

/// The number of the target's group of names, which it makes on the target's first run.
fn group(tx: &Transaction<'_>, project: &str, target: &str) -> rusqlite::Result<i64> {
    tx.prepare_cached(
        "INSERT INTO case_group (project, target) VALUES (?1, ?2)
         ON CONFLICT (project, target) DO UPDATE SET target = excluded.target RETURNING id",
    )?
    .query_row([project, target], |row| row.get(0))
}

/// The number of each row's case, in the rows' order. A case the target never had gets the next one.
fn numbers(tx: &Transaction<'_>, group: i64, rows: &[&CaseRow]) -> rusqlite::Result<Vec<u32>> {
    let known = names::of_group(tx, group)?;
    let mut next = known
        .last()
        .map_or(Some(0), |last| last.number.checked_add(1));
    let mut by_name: HashMap<(bool, &str, &str), u32> = known
        .iter()
        .map(|n| ((n.whole, n.key.as_str(), n.id.as_str()), n.number))
        .collect();
    let mut insert = tx.prepare_cached(
        "INSERT INTO case_name (group_id, number, whole, case_key, case_id)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    rows.iter()
        .map(|row| {
            let name = (row.whole, row.case_key.as_str(), row.case_id.as_str());
            if let Some(number) = by_name.get(&name) {
                return Ok(*number);
            }
            let number = next.ok_or_else(|| refused("a target ran out of case numbers"))?;
            insert.execute(params![group, number, name.0, name.1, name.2])?;
            next = number.checked_add(1);
            by_name.insert(name, number);
            Ok(number)
        })
        .collect()
}

fn insert_set(
    tx: &Transaction<'_>,
    (run_id, target, group): (&str, &str, i64),
    rows: &[&CaseRow],
    numbers: &[u32],
) -> rusqlite::Result<()> {
    let mut attempts: Vec<Attempt<'_>> = rows
        .iter()
        .zip(numbers)
        .map(|(row, number)| Attempt::of(*number, row))
        .collect();
    attempts.sort_by_key(|a| (a.number, a.attempt));
    let same = |pair: &[Attempt<'_>]| {
        (pair[0].number, pair[0].attempt) == (pair[1].number, pair[1].attempt)
    };
    if attempts.windows(2).any(same) {
        return Err(refused("a run gave one attempt of a case twice"));
    }
    let first = || attempts.iter().filter(|a| a.attempt == 1);
    let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    tx.prepare_cached(
        "INSERT INTO case_set (run_id, target, group_id, cases, longest_ns, failed, packed)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?
    .execute(params![
        run_id,
        target,
        group,
        count(first().count()),
        first()
            .filter_map(|a| a.duration_ns)
            .max()
            .map(crate::timings::clamp),
        count(
            attempts
                .iter()
                .filter(|a| a.status == crate::outcome::FAILED)
                .count()
        ),
        pack(&attempts),
    ])?;
    Ok(())
}

fn sweep(tx: &Transaction<'_>, group: i64) -> rusqlite::Result<()> {
    let count = |sql: &str| -> rusqlite::Result<usize> {
        let n: Option<i64> = tx.prepare_cached(sql)?.query_row([group], |r| r.get(0))?;
        Ok(n.and_then(|n| usize::try_from(n).ok()).unwrap_or(0))
    };
    let names = count("SELECT count(*) FROM case_name WHERE group_id = ?1")?;
    let largest = count("SELECT max(cases) FROM case_set WHERE group_id = ?1")?;
    if names <= largest * 2 + SPARE_NAMES {
        return Ok(());
    }
    let mut used = BTreeSet::new();
    let mut sets = tx.prepare_cached("SELECT packed FROM case_set WHERE group_id = ?1")?;
    let mut rows = sets.query([group])?;
    while let Some(row) = rows.next()? {
        let packed: Vec<u8> = row.get(0)?;
        // What this build cannot read may use any name.
        let Some(attempts) = unpack(&packed) else {
            return Ok(());
        };
        used.extend(attempts.iter().map(|a| a.number));
    }
    let mut drop =
        tx.prepare_cached("DELETE FROM case_name WHERE group_id = ?1 AND number = ?2")?;
    for name in names::of_group(tx, group)? {
        if !used.contains(&name.number) {
            drop.execute(params![group, name.number])?;
        }
    }
    Ok(())
}

/// A write that would leave a history nobody could read right, so the whole batch is dropped.
fn refused(why: &str) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT),
        Some(why.to_owned()),
    )
}
