//! What a listed command shows of its records: the scripts that ran, which of them each target
//! needed and when each was first red. Reading only these keeps a long list of commands cheap.

use super::StepCost;
use super::read::step;
use crate::commands::Command;
use crate::commands::read::{duration, lines};
use crate::store::RECORDS_SCHEMA;
use rusqlite::{Connection, Row};
use std::collections::HashMap;
use std::time::Duration;

/// The order in which a command's work could go, as far as it was recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Graph {
    /// In the order they started.
    pub scripts: Vec<StepCost>,
    /// One for each target it was to run, whatever became of it, by kind and name.
    pub targets: Vec<Needs>,
    /// How long it waited for a free build folder before it queued.
    pub folder_wait: Option<Duration>,
}

/// What one target needed, all of its parts together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Needs {
    /// `test`, or the gate's step.
    pub kind: String,
    pub target: String,
    /// The scripts, in their order. `None`: nobody recorded it.
    pub scripts: Option<Vec<String>>,
    /// When its first red result was sure, from the command's start.
    pub first_red: Option<Duration>,
}

/// Gives each of `commands` its graph, from a store at schema `written`. One that an older fastgate
/// wrote has none. Each table is asked once for all of them, because a list can be long.
pub(in crate::commands) fn fill(
    conn: &Connection,
    written: u32,
    commands: &mut [Command],
) -> rusqlite::Result<()> {
    if written < RECORDS_SCHEMA {
        return Ok(());
    }
    let ids: Vec<&str> = commands.iter().map(|c| c.id.as_str()).collect();
    let ids = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_owned());
    let mut graphs: HashMap<String, Graph> = HashMap::new();
    each(
        conn,
        "SELECT id, shared_folder_wait_ns FROM command_run
         WHERE id IN (SELECT value FROM json_each(?1)) AND shared_folder_wait_ns IS NOT NULL",
        (&ids, &mut graphs),
        |row, graph| {
            graph.folder_wait = duration(row, 1)?;
            Ok(())
        },
    )?;
    each(
        conn,
        "SELECT command_id, kind, step, status, start_ns, wall_ns, start_wait_ns FROM command_step
         WHERE command_id IN (SELECT value FROM json_each(?1))
         ORDER BY command_id, start_ns, kind, step",
        (&ids, &mut graphs),
        |row, graph| {
            graph.scripts.push(step(row, 1)?);
            Ok(())
        },
    )?;
    each(
        conn,
        "SELECT command_id, kind, target, needs, first_red_ns FROM command_proof
         WHERE command_id IN (SELECT value FROM json_each(?1))
         ORDER BY command_id, kind, target, part",
        (&ids, &mut graphs),
        |row, graph| {
            let scripts: Option<String> = row.get(3)?;
            let part = Needs {
                kind: row.get(1)?,
                target: row.get(2)?,
                scripts: scripts.map(|names| lines(Some(&names))),
                first_red: duration(row, 4)?,
            };
            add(&mut graph.targets, part);
            Ok(())
        },
    )?;
    for command in commands {
        command.graph = graphs.remove(&command.id);
    }
    Ok(())
}

/// Reads each row into the graph of the command that its first column names.
fn each(
    conn: &Connection,
    sql: &str,
    (ids, graphs): (&str, &mut HashMap<String, Graph>),
    read: fn(&Row<'_>, &mut Graph) -> rusqlite::Result<()>,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(sql)?;
    let mut rows = statement.query([ids])?;
    while let Some(row) = rows.next()? {
        let id = row.get_ref(0)?.as_str()?;
        if !graphs.contains_key(id) {
            graphs.insert(id.to_owned(), Graph::default());
        }
        if let Some(graph) = graphs.get_mut(id) {
            read(row, graph)?;
        }
    }
    Ok(())
}

/// Adds one part of a target, the parts of a target one after the other: the target needs what any
/// of them needs, and is red with the first.
fn add(targets: &mut Vec<Needs>, part: Needs) {
    let of = targets.last_mut();
    let Some(target) = of.filter(|t| t.kind == part.kind && t.target == part.target) else {
        return targets.push(part);
    };
    target.first_red = match (target.first_red, part.first_red) {
        (Some(one), Some(other)) => Some(one.min(other)),
        (one, other) => one.or(other),
    };
    // Of a part that does not say it, the whole is not known.
    let both = target.scripts.take().zip(part.scripts);
    target.scripts = both.map(|(mut all, more)| {
        for script in more {
            if !all.contains(&script) {
                all.push(script);
            }
        }
        all
    });
}
