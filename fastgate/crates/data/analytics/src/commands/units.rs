//! The units of a gate's lint, typecheck and check steps, such as one linter in one folder: which
//! of them an earlier pass answered, and how long the others took.

use super::read::unsigned;
use super::{Command, NEWEST_FOR_A_PASS, WhyRan, duration, why_ran};
use crate::Reader;
use crate::store::UNITS_SCHEMA;
use crate::timings::{nanos, read_error};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::time::Duration;

/// The command that has such units.
const GATE: &str = "gate";

/// One unit of a gate's step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitCost {
    /// The gate's step: `lint`, `typecheck` or `check`.
    pub step: String,
    pub unit: String,
    /// `passed`, `failed` or `not_run`.
    pub status: String,
    /// Whether an earlier pass answered it, so that nothing of it ran.
    pub reused: bool,
    /// How long it ran. For one that a pass answered: how long it took when a kept gate last ran it
    /// green, which the store works out as it writes the command, so it is ignored in a command to
    /// write. `None` when it never started, or no such gate is kept.
    pub time: Option<Duration>,
    /// What its own look for a pass said. `None`: not recorded, or it did not look.
    pub why_ran: Option<WhyRan>,
}

pub(super) fn insert(tx: &Transaction<'_>, c: &Command, known: u32) -> rusqlite::Result<()> {
    if known < UNITS_SCHEMA {
        return Ok(());
    }
    for unit in &c.units {
        let time = match unit.reused {
            true => earned(tx, (&c.project, &unit.step), &unit.unit)?,
            false => unit.time.map(nanos),
        };
        let (why, changed, name) = why_ran::cells(unit.why_ran.as_ref());
        tx.prepare_cached(
            "INSERT OR IGNORE INTO command_unit
               (command_id, step, unit, status, reused, time_ns, why_ran, ran_changed, ran_name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?
        .execute(params![
            c.id,
            unit.step,
            unit.unit,
            unit.status,
            unit.reused,
            time,
            why,
            changed,
            name,
        ])?;
    }
    Ok(())
}

/// How long the unit took when it last ran green, among the project's newest commands. The row of a
/// unit that a pass answered holds that time too, so the newest gate that knows it is enough.
fn earned(
    conn: &Connection,
    (project, step): (&str, &str),
    unit: &str,
) -> rusqlite::Result<Option<i64>> {
    conn.prepare_cached(
        "SELECT u.time_ns
         FROM (SELECT id, started_ms, command FROM command_run WHERE project = ?1
               ORDER BY started_ms DESC LIMIT ?4) c
           CROSS JOIN command_unit u
         WHERE c.command = 'gate' AND u.command_id = c.id AND u.step = ?2 AND u.unit = ?3
           AND u.status = 'passed' AND u.time_ns IS NOT NULL
         ORDER BY c.started_ms DESC LIMIT 1",
    )?
    .query_row(params![project, step, unit, NEWEST_FOR_A_PASS], |row| {
        row.get(0)
    })
    .optional()
}

/// How long each of `units` took when a kept gate of the project last ran it green in `step`, in
/// their order. `None` for one that no such gate ran.
pub fn unit_times<'a>(
    reader: &Reader,
    (project, step): (&str, &str),
    units: impl IntoIterator<Item = &'a str>,
) -> fastgate_diag::Result<Vec<Option<Duration>>> {
    if reader.schema().written < UNITS_SCHEMA {
        return Ok(units.into_iter().map(|_| None).collect());
    }
    let mut times = Vec::new();
    for unit in units {
        let time = earned(reader.connection(), (project, step), unit).map_err(read_error)?;
        times.push(time.map(|ns| Duration::from_nanos(unsigned(ns))));
    }
    Ok(times)
}

/// Gives each gate of `commands` its units, from a store at schema `written`.
pub(super) fn fill(
    conn: &Connection,
    written: u32,
    commands: &mut [Command],
) -> rusqlite::Result<()> {
    if written < UNITS_SCHEMA {
        return Ok(());
    }
    let gates: Vec<usize> = commands
        .iter()
        .enumerate()
        .filter(|(_, c)| c.command == GATE)
        .map(|(at, _)| at)
        .collect();
    if gates.is_empty() {
        return Ok(());
    }
    let ids = {
        let ids: Vec<&str> = gates.iter().map(|&at| commands[at].id.as_str()).collect();
        serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_owned())
    };
    let mut statement = conn.prepare_cached(
        "SELECT j.key, u.step, u.unit, u.status, u.reused, u.time_ns,
           u.why_ran, u.ran_changed, u.ran_name
         FROM json_each(?1) j CROSS JOIN command_unit u ON u.command_id = j.value",
    )?;
    let mut rows = statement.query([ids])?;
    while let Some(row) = rows.next()? {
        let at: usize = row.get(0)?;
        commands[gates[at]].units.push(UnitCost {
            step: row.get(1)?,
            unit: row.get(2)?,
            status: row.get(3)?,
            reused: row.get(4)?,
            time: duration(row, 5)?,
            why_ran: why_ran::read(row.get(6)?, row.get(7)?, row.get(8)?),
        });
    }
    Ok(())
}
