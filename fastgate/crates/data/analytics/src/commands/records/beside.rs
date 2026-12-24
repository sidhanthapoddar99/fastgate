//! What the project's run graph would have done with what a command worked on, beside what the
//! passes did, which alone decided. A target, part or unit has a row of its own where the two did
//! not say the same, and where the graph had a green result and the work ran all the same. All
//! others are nearly everything and nobody reads them one by one, so they are added up.

use super::Proof;
use crate::Reader;
use crate::commands::Command;
use crate::commands::read::{duration, unsigned};
use crate::store::GRAPH_SCHEMA;
use crate::timings::{clamp, nanos, read_error};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use std::collections::BTreeMap;
use std::time::Duration;

/// One target, part or unit, and what each of the two would have done with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Beside {
    /// `test` for a target, or the gate's step that the unit belongs to.
    pub kind: String,
    /// The target or the unit.
    pub target: String,
    pub part: Option<String>,
    /// How the two answers stand to each other, as one of the words here.
    pub result: String,
    /// Whether it started.
    pub ran: bool,
    /// The run whose green the graph would have given.
    pub origin: Option<String>,
    /// How it ended that the graph would have answered, as one of the words here. `None` where it
    /// did not run, or where the graph had no answer for it.
    pub ended: Option<String>,
    /// Why the graph would have run it, what the passes saw and the graph did not, or why nobody
    /// can say.
    pub why: Option<String>,
    /// How long it ran without what is known of its waits for others. The store fills in how long one
    /// that a pass answered had run when it earned that.
    pub time: Option<Duration>,
    /// The processor time it used.
    pub core: Option<Duration>,
}

impl Beside {
    pub const BOTH_REUSE: &str = "both_reuse";
    pub const BOTH_RUN: &str = "both_run";
    pub const ONLY_PASSES_REUSE: &str = "only_passes_reuse";
    pub const ONLY_GRAPH_REUSES: &str = "only_graph_reuses";
    pub const NOT_COMPARED: &str = "not_compared";

    /// It found what the graph's result had found.
    pub const SAME: &str = "same";
    /// It is green over other cases or files.
    pub const OTHER_CASES: &str = "other_cases";
    /// It is red, and nobody can say that it is so over the same files.
    pub const RED: &str = "red";
    /// It is red over the very files that the graph would have called green.
    pub const WRONG_GREEN: &str = "wrong_green";
    /// Nothing says it, such as after a run that was stopped.
    pub const UNKNOWN: &str = "unknown";

    /// Whether it ended red though the graph had a green result for it.
    pub fn is_red(&self) -> bool {
        matches!(self.ended.as_deref(), Some(Self::RED | Self::WRONG_GREEN))
    }

    fn stands_alone(&self) -> bool {
        let differs = [Self::ONLY_PASSES_REUSE, Self::ONLY_GRAPH_REUSES];
        differs.contains(&self.result.as_str()) || self.ended.is_some()
    }
}

/// Some times added up, and how many of them are in the sum: the others are not known.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Added {
    pub known: Duration,
    pub times: u64,
}

impl Added {
    fn add(&mut self, time: Option<Duration>) {
        if let Some(time) = time {
            self.known = self.known.saturating_add(time);
            self.times += 1;
        }
    }
}

/// Those of one command and kind for which both said the same, or for which nobody can say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Alike {
    pub kind: String,
    pub result: String,
    pub ran: bool,
    /// Why nobody can say. `None` where both said the same.
    pub why: Option<String>,
    pub times: u64,
    pub time: Added,
    pub core: Added,
}

/// What one command says of the graph.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GraphBeside {
    pub alone: Vec<Beside>,
    pub alike: Vec<Alike>,
}

/// Adds what the graph would have done to the command `c`, which is written already with all that
/// its passes saved.
pub(in crate::commands) fn insert(
    tx: &Transaction<'_>,
    c: &Command,
    rows: &[Beside],
    known: u32,
) -> rusqlite::Result<()> {
    if known < GRAPH_SCHEMA {
        return Ok(());
    }
    let mut alike: BTreeMap<_, Alike> = BTreeMap::new();
    // Of two rows with one name the last one stays, and that must be the red one.
    let (red, others): (Vec<&Beside>, _) = rows.iter().partition(|row| row.is_red());
    for row in others.into_iter().chain(red) {
        let time = match row.time {
            None if !row.ran => earned(tx, &c.id, row)?,
            time => time,
        };
        if row.stands_alone() {
            insert_alone(tx, &c.id, row, time)?;
            continue;
        }
        let why = (row.why.clone()).filter(|_| row.result == Beside::NOT_COMPARED);
        let key = (&row.kind, &row.result, row.ran, why);
        let of = alike.entry(key).or_default();
        of.times += 1;
        of.time.add(time);
        of.core.add(row.core);
    }
    for ((kind, result, ran, why), of) in alike {
        tx.prepare_cached(
            "INSERT INTO command_graph_alike
               (command_id, kind, result, ran, why, times, time_ns, timed, core_ns, cored)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?
        .execute(params![
            c.id,
            kind,
            result,
            ran,
            why.unwrap_or_default(),
            clamp(of.times),
            nanos(of.time.known),
            clamp(of.time.times),
            nanos(of.core.known),
            clamp(of.core.times),
        ])?;
    }
    Ok(())
}

fn insert_alone(
    tx: &Transaction<'_>,
    id: &str,
    row: &Beside,
    time: Option<Duration>,
) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "INSERT OR REPLACE INTO command_graph
           (command_id, kind, target, part, result, ran, origin, ended, why, time_ns, core_ns)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?
    .execute(params![
        id,
        row.kind,
        row.target,
        row.part.as_deref().unwrap_or_default(),
        row.result,
        row.ran,
        row.origin,
        row.ended,
        row.why,
        time.map(nanos),
        row.core.map(nanos),
    ])?;
    Ok(())
}

/// How long it took when it earned the pass that answered it in the command `id`, as the store has
/// worked it out already. A pass of a target with parts says nothing of one part.
fn earned(tx: &Transaction<'_>, id: &str, row: &Beside) -> rusqlite::Result<Option<Duration>> {
    if row.part.is_some() {
        return Ok(None);
    }
    let time = |kept: &Row<'_>| duration(kept, 0);
    let kept = match row.kind.as_str() {
        Proof::TEST => tx
            .prepare_cached(
                "SELECT saved_ns FROM command_reused WHERE command_id = ?1 AND target = ?2",
            )?
            .query_row([id, &row.target], time),
        step => tx
            .prepare_cached(
                "SELECT time_ns FROM command_unit
                 WHERE command_id = ?1 AND step = ?2 AND unit = ?3 AND reused",
            )?
            .query_row([id, step, &row.target], time),
    };
    Ok(kept.optional()?.flatten())
}

/// What the kept commands say of the graph that started from the first of these milliseconds on
/// and before the second, each under its ID. A command without one here says nothing of it.
pub fn graphs_beside(
    reader: &Reader,
    period: (i64, i64),
) -> fastgate_diag::Result<BTreeMap<String, GraphBeside>> {
    if reader.schema().written < GRAPH_SCHEMA {
        return Ok(BTreeMap::new());
    }
    reader.in_one_snapshot(|reader| read(reader.connection(), period).map_err(read_error))
}

fn read(
    conn: &Connection,
    (from_ms, until_ms): (i64, i64),
) -> rusqlite::Result<BTreeMap<String, GraphBeside>> {
    let mut found: BTreeMap<String, GraphBeside> = BTreeMap::new();
    let mut alone = conn.prepare(
        "SELECT g.command_id, g.kind, g.target, g.part, g.result, g.ran, g.origin, g.ended, g.why,
           g.time_ns, g.core_ns
         FROM command_run c JOIN command_graph g ON g.command_id = c.id
         WHERE c.started_ms >= ?1 AND c.started_ms < ?2
         ORDER BY g.command_id, g.kind, g.target, g.part",
    )?;
    for row in alone.query_map([from_ms, until_ms], read_alone)? {
        let (id, row) = row?;
        found.entry(id).or_default().alone.push(row);
    }
    let mut alike = conn.prepare(
        "SELECT g.command_id, g.kind, g.result, g.ran, g.why, g.times, g.time_ns, g.timed,
           g.core_ns, g.cored
         FROM command_run c JOIN command_graph_alike g ON g.command_id = c.id
         WHERE c.started_ms >= ?1 AND c.started_ms < ?2
         ORDER BY g.command_id, g.kind, g.result, g.ran, g.why",
    )?;
    for row in alike.query_map([from_ms, until_ms], read_alike)? {
        let (id, row) = row?;
        found.entry(id).or_default().alike.push(row);
    }
    Ok(found)
}

fn read_alone(row: &Row<'_>) -> rusqlite::Result<(String, Beside)> {
    let beside = Beside {
        kind: row.get(1)?,
        target: row.get(2)?,
        part: filled(row.get(3)?),
        result: row.get(4)?,
        ran: row.get(5)?,
        origin: row.get(6)?,
        ended: row.get(7)?,
        why: row.get(8)?,
        time: duration(row, 9)?,
        core: duration(row, 10)?,
    };
    Ok((row.get(0)?, beside))
}

fn read_alike(row: &Row<'_>) -> rusqlite::Result<(String, Alike)> {
    let added = |at: usize| -> rusqlite::Result<Added> {
        Ok(Added {
            known: duration(row, at)?.unwrap_or_default(),
            times: unsigned(row.get(at + 1)?),
        })
    };
    let alike = Alike {
        kind: row.get(1)?,
        result: row.get(2)?,
        ran: row.get(3)?,
        why: filled(row.get(4)?),
        times: unsigned(row.get(5)?),
        time: added(6)?,
        core: added(8)?,
    };
    Ok((row.get(0)?, alike))
}

fn filled(text: String) -> Option<String> {
    Some(text).filter(|text| !text.is_empty())
}
