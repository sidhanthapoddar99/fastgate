//! Reading the records back.

use super::cases::unpacked;
use super::{Changed, Listed, Proof, Question, Records, StepCost};
use crate::commands::NO_CACHE_FLAG;
use crate::commands::read::{duration, lines};
use crate::store::RECORDS_SCHEMA;
use crate::timings::read_error;
use crate::{Reader, Store};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::time::Duration;

/// The record of one command and the cases of its targets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kept {
    pub records: Records,
    /// A target without one here: nobody knows its cases.
    pub cases: Vec<Listed>,
}

/// What the command `id` left. `None` when an older fastgate wrote it, or the store has no such
/// command.
pub fn records(reader: &Reader, id: &str) -> fastgate_diag::Result<Option<Kept>> {
    if reader.schema().written < RECORDS_SCHEMA {
        return Ok(None);
    }
    let written = reader.schema().written;
    reader.in_one_snapshot(|reader| read(reader.connection(), written, id).map_err(read_error))
}

/// Tracked edits and time to a verdict past the wait in line. Only whole commands that
/// allowed reuse count. Their targets, proofs and cases can stay on disk.
pub fn edits_in(
    reader: &Reader,
    project: &str,
    (from_ms, until_ms): (i64, i64),
) -> fastgate_diag::Result<Vec<(Changed, Duration)>> {
    if reader.schema().written < RECORDS_SCHEMA {
        return Ok(Vec::new());
    }
    let mut query = reader
        .connection()
        .prepare(
            "SELECT changed_files, changed_count, whole_ns - waited_ns
             FROM command_run
             WHERE project = ?1 AND started_ms >= ?2 AND started_ms < ?3
               AND changed_count > 0 AND changed_files IS NOT NULL
               AND exit IN (0, 1) AND waited_ns BETWEEN 0 AND whole_ns
               AND filter IS NULL AND json_type(args) = 'array'
               AND NOT EXISTS (SELECT 1 FROM json_each(command_run.args) WHERE value = ?4)",
        )
        .map_err(read_error)?;
    let args = params![project, from_ms, until_ms, NO_CACHE_FLAG];
    let rows = query
        .query_map(args, |row| {
            let names = row.get_ref(0)?.as_str()?;
            let files = changed(names, row.get(1)?);
            Ok((files, Duration::from_nanos(row.get(2)?)))
        })
        .map_err(read_error)?;
    rows.collect::<rusqlite::Result<_>>().map_err(read_error)
}

fn changed(names: &str, count: u32) -> Changed {
    Changed {
        count,
        names: lines(Some(names)),
    }
}

/// When the last kept command of a project's checkout started before `before_ms`. `None`: the
/// store has none.
pub fn started_before(
    store: &Store,
    (project, worktree): (&str, &str),
    before_ms: i64,
) -> fastgate_diag::Result<Option<i64>> {
    let mut last = store
        .connection()
        .prepare_cached(
            "SELECT started_ms FROM command_run
             WHERE worktree = ?2 AND started_ms < ?3 AND project = ?1
             ORDER BY started_ms DESC LIMIT 1",
        )
        .map_err(read_error)?;
    let found = last.query_row(params![project, worktree, before_ms], |row| row.get(0));
    found.optional().map_err(read_error)
}

fn read(conn: &Connection, written: u32, id: &str) -> rusqlite::Result<Option<Kept>> {
    let of_run = conn
        .query_row(
            "SELECT shared_folder_wait_ns, changed_files, changed_count
             FROM command_run WHERE id = ?1",
            [id],
            |row| {
                let names: Option<String> = row.get(1)?;
                let count: Option<u32> = row.get(2)?;
                Ok(Records {
                    shared_folder_wait: duration(row, 0)?,
                    changed: names
                        .zip(count)
                        .map(|(names, count)| changed(&names, count)),
                    ..Records::default()
                })
            },
        )
        .optional()?;
    let Some(mut records) = of_run else {
        return Ok(None);
    };
    records.steps = all(
        conn,
        "SELECT kind, step, status, start_ns, wall_ns, start_wait_ns FROM command_step
         WHERE command_id = ?1 ORDER BY start_ns, kind, step",
        id,
        |row| step(row, 0),
    )?;
    records.proofs = all(conn, PROOFS, id, proof)?;
    records.builds = super::builds::of_command(conn, written, id)?;
    let cases = all(
        conn,
        "SELECT c.command_id, c.target, c.part, c.ended_ms, c.whole, c.unproved, c.project, l.names
         FROM command_cases c JOIN case_list l ON l.id = c.list_id
         WHERE c.command_id = ?1 ORDER BY c.target, c.part",
        id,
        cases,
    )?;
    let silent = records == Records::default() && cases.is_empty();
    Ok((!silent).then_some(Kept { records, cases }))
}

/// The script whose six columns start at `at`: its kind, name, status, start, time and wait.
pub(super) fn step(row: &Row<'_>, at: usize) -> rusqlite::Result<StepCost> {
    Ok(StepCost {
        kind: row.get(at)?,
        step: row.get(at + 1)?,
        status: row.get(at + 2)?,
        start: duration(row, at + 3)?,
        wall: duration(row, at + 4)?.unwrap_or_default(),
        start_wait: duration(row, at + 5)?,
    })
}

pub(super) fn all<T>(
    conn: &Connection,
    sql: &str,
    id: &str,
    each: fn(&Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    let mut statement = conn.prepare_cached(sql)?;
    let rows = statement.query_map([id], each)?;
    rows.collect()
}

fn part(row: &Row<'_>, at: usize) -> rusqlite::Result<Option<String>> {
    let part: String = row.get(at)?;
    Ok(Some(part).filter(|part| !part.is_empty()))
}

/// What [`proof`] reads of one command.
pub(super) const PROOFS: &str = "SELECT target, part, work, build, filtered, packages, doctests,
    evidence, checked, checked_why, first_red_ns, needs, kind
  FROM command_proof WHERE command_id = ?1 ORDER BY kind, target, part";

pub(super) fn proof(row: &Row<'_>) -> rusqlite::Result<Proof> {
    let list = |at| -> rusqlite::Result<Option<Vec<String>>> {
        let text: Option<String> = row.get(at)?;
        Ok(text.map(|text| lines(Some(&text))))
    };
    let filtered: Option<bool> = row.get(4)?;
    let (packages, doctests) = (list(5)?, row.get(6)?);
    Ok(Proof {
        kind: row.get(12)?,
        target: row.get(0)?,
        part: part(row, 1)?,
        work: row.get(2)?,
        build: row.get(3)?,
        question: filtered.map(|filtered| Question {
            filtered,
            packages,
            doctests,
        }),
        evidence: row.get(7)?,
        checked: row.get(8)?,
        checked_why: row.get(9)?,
        first_red: duration(row, 10)?,
        needs: list(11)?,
    })
}

fn cases(row: &Row<'_>) -> rusqlite::Result<Listed> {
    let marks = |at| {
        let bytes: Vec<u8> = row.get(at)?;
        let damaged = || rusqlite::Error::IntegralValueOutOfRange(at, bytes.len() as i64);
        unpacked(&bytes).ok_or_else(damaged)
    };
    Ok(Listed {
        run: row.get(0)?,
        target: row.get(1)?,
        part: part(row, 2)?,
        ended_ms: row.get(3)?,
        whole: row.get(4)?,
        unproved: marks(5)?,
        project: row.get(6)?,
        cases: marks(7)?,
    })
}

/// Cases proved at the first attempt in a recent execution with the same inputs. Look back
/// only among the last 100 commands of this project, even when no other run matches.
pub fn passed_before(
    reader: &Reader,
    project: &str,
    before_ms: i64,
    proof: &Proof,
) -> fastgate_diag::Result<std::collections::BTreeSet<u64>> {
    let (Some(work), Some(evidence)) = (proof.work, proof.evidence) else {
        return Ok(Default::default());
    };
    if reader.schema().written < RECORDS_SCHEMA || proof.kind != Proof::TEST {
        return Ok(Default::default());
    }
    let query = "WITH recent AS (
        SELECT id, started_ms FROM command_run
        WHERE project = ?1 AND started_ms < ?2 AND edited IS NULL
        ORDER BY started_ms DESC LIMIT 100
    )
    SELECT c.command_id, c.target, c.part, c.ended_ms, c.whole, c.unproved, c.project, l.names
    FROM recent r JOIN command_proof p ON p.command_id = r.id
    JOIN command_cases c ON c.command_id = p.command_id AND c.target = p.target AND c.part = p.part
    JOIN case_list l ON l.id = c.list_id
    WHERE p.kind = 'test' AND p.target = ?3 AND p.part = ?4 AND p.work = ?5 AND p.evidence = ?6
      AND p.checked IN ('stored', 'not_stored') AND c.ended_ms < ?2 AND c.project = ?1
    ORDER BY r.started_ms DESC LIMIT 1";
    let part = proof.part.as_deref().unwrap_or_default();
    let args = params![project, before_ms, proof.target, part, work, evidence];
    let found = reader
        .connection()
        .query_row(query, args, cases)
        .optional()
        .map_err(read_error)?;
    Ok(found.map_or_else(Default::default, |mut listed| {
        listed.cases.retain(|case| !listed.unproved.contains(case));
        listed.cases
    }))
}
