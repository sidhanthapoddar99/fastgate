//! Earlier commands whose tests did the very same work as those of a command that has just ended.

use super::read::{PROOFS, all, proof};
use super::{Proof, Question};
use crate::Reader;
use crate::commands::Command;
use crate::commands::read::{columns, command, whole};
use crate::store::RECORDS_SCHEMA;
use crate::timings::read_error;
use rusqlite::{Connection, params};

/// How many commands of the project are looked at, the newest first.
const LOOKED_AT: u32 = 500;

/// How many of those that ran one of the tests on the same work are read whole.
const READ: u32 = 60;

/// What one test worked on, and whether an earlier pass answered it.
type Work<'a> = (
    (&'a str, Option<&'a str>),
    (Option<i64>, Option<i64>),
    Option<&'a Question>,
    bool,
);

/// The green commands of its project before `of`, the newest first, that ran the same tests afresh
/// on the same files, with the same tools, settings and variables, and took the same ones from an
/// earlier pass. `proofs` are its own. None when one of its tests does not say what it worked on,
/// such as one that always runs, because then nobody knows what the project changed.
pub fn same_work(
    reader: &Reader,
    of: &Command,
    proofs: &[Proof],
) -> fastgate_diag::Result<Vec<Command>> {
    let works = works(proofs);
    let known = works.iter().all(|(_, (work, _), ..)| work.is_some());
    let fresh = works.iter().find(|(.., reused)| !reused);
    let Some(fresh) = fresh.filter(|_| known && reader.schema().written >= RECORDS_SCHEMA) else {
        return Ok(Vec::new());
    };
    reader.in_one_snapshot(|reader| {
        let (conn, written) = (reader.connection(), reader.schema().written);
        read(conn, written, of, (&works, fresh)).map_err(read_error)
    })
}

/// The commands before `of` whose tests are all the same as `works`, one of which is `fresh`.
fn read(
    conn: &Connection,
    written: u32,
    of: &Command,
    (works, fresh): (&[Work<'_>], &Work<'_>),
) -> rusqlite::Result<Vec<Command>> {
    let mut same = Vec::new();
    for command in with_one(conn, written, of, fresh)? {
        let own = all(conn, PROOFS, &command.id, proof)?;
        if self::works(&own) == works {
            same.push(command);
        }
    }
    whole(conn, written, same)
}

/// The tests among `proofs`, by their names.
fn works(proofs: &[Proof]) -> Vec<Work<'_>> {
    let tests = proofs.iter().filter(|proof| proof.kind == Proof::TEST);
    let mut works: Vec<Work<'_>> = tests
        .map(|proof| {
            (
                (proof.target.as_str(), proof.part.as_deref()),
                (proof.work, proof.evidence),
                proof.question.as_ref(),
                proof.checked.as_deref() == Some(Proof::REUSED),
            )
        })
        .collect();
    works.sort_by_key(|(name, ..)| *name);
    works
}

/// The commands that ran this one test on the same work, without what they ran. The newest are
/// taken first and then their proofs, each by its key, so no other command is read.
fn with_one(
    conn: &Connection,
    written: u32,
    of: &Command,
    ((target, part), (work, evidence), ..): &Work<'_>,
) -> rusqlite::Result<Vec<Command>> {
    let mut query = conn.prepare(&format!(
        "WITH recent AS (
           SELECT id, started_ms FROM command_run
           WHERE project = ?1 AND started_ms < ?2 ORDER BY started_ms DESC LIMIT {LOOKED_AT}
         )
         SELECT {} FROM recent r
         CROSS JOIN command_proof p ON p.command_id = r.id AND p.kind = 'test'
           AND p.target = ?3 AND p.part = ?4
         CROSS JOIN command_run c ON c.id = r.id
         WHERE p.work = ?5 AND p.evidence = ?6 AND p.checked IS NOT 'reused'
           AND c.command = ?7 AND c.exit = 0 AND c.filter IS NULL AND c.edited IS NULL
         ORDER BY r.started_ms DESC LIMIT {READ}",
        columns(written)
    ))?;
    let part = part.unwrap_or_default();
    let args = params![
        of.project,
        of.started_ms,
        target,
        part,
        work,
        evidence,
        of.command
    ];
    let rows = query.query_map(args, command)?;
    rows.collect()
}
