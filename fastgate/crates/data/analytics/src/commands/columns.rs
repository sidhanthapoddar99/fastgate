//! The columns that later steps of the schema gave a command's rows. Each is named once, with the
//! step that added it, what a build that knows it writes there, and where it belongs when it is
//! read, so that a new one is a new entry here and nothing else.

use super::read::{duration, unsigned};
use super::{Command, Held, Reused, TargetCost, Waits, short_id, why_ran};
use crate::store::{
    ASKED_SCHEMA, BUILDS_SCHEMA, MEANS_SCHEMA, OVERLAP_SCHEMA, REBUILT_SCHEMA, RERUN_CAUSE_SCHEMA,
    SAVED_SCHEMA, SHORT_ID_SCHEMA, STARTER_SCHEMA, UNITS_SCHEMA, WAITS_SCHEMA, WHY_RAN_SCHEMA,
    WIDTHS_SCHEMA, WRITTEN_SCHEMA,
};
use crate::timings::{clamp, nanos};
use fastgate_base::starter::Starter;
use rusqlite::types::{FromSql, Value};
use rusqlite::{Row, ToSql};
use std::time::Duration;

/// Columns that one step added and that are read together.
pub(super) struct Newer<T: 'static> {
    schema: u32,
    names: &'static [&'static str],
    /// One for each of `names`.
    cells: fn(&T) -> Vec<Value>,
    read: fn(&mut T, &Cells<'_, '_, T>) -> rusqlite::Result<()>,
}

/// The newer columns of `command_run`.
pub(super) const OF_RUN: &[Newer<Command>] = &[
    Newer {
        schema: ASKED_SCHEMA,
        names: &["args", "wait_kind", "edited", "grant_bytes"],
        cells: |c| {
            vec![
                c.args_text().into(),
                c.wait_kind.clone().into(),
                c.edited.clone().into(),
                c.grant_bytes.map(clamp).into(),
            ]
        },
        read: |c, cells| {
            let args: Option<String> = cells.get("args")?;
            c.args = args.and_then(|args| serde_json::from_str(&args).ok());
            c.wait_kind = cells.get("wait_kind")?;
            c.edited = cells.get("edited")?;
            c.grant_bytes = cells.get::<Option<i64>>("grant_bytes")?.map(unsigned);
            Ok(())
        },
    },
    Newer {
        schema: SAVED_SCHEMA,
        names: &["saved_ms"],
        cells: |c| vec![c.saved_ms.into()],
        read: |c, cells| {
            c.saved_ms = cells.get("saved_ms")?;
            Ok(())
        },
    },
    Newer {
        schema: STARTER_SCHEMA,
        names: &["started_by", "agent", "agent_session"],
        cells: |c| {
            let (starter, agent, session) = c.started_by.parts();
            vec![starter.to_owned().into(), text(agent), text(session)]
        },
        read: |c, cells| {
            let starter: Option<String> = cells.get("started_by")?;
            let (agent, session) = (cells.get("agent")?, cells.get("agent_session")?);
            c.started_by = Starter::from_parts(starter.as_deref(), agent, session);
            Ok(())
        },
    },
    Newer {
        schema: MEANS_SCHEMA,
        names: &["grant_threads"],
        cells: |c| vec![c.grant_threads.into()],
        read: |c, cells| {
            c.grant_threads = cells.get("grant_threads")?;
            Ok(())
        },
    },
    Newer {
        schema: SHORT_ID_SCHEMA,
        names: &["short_id", "report"],
        cells: |c| {
            let short_id = c.short_id.clone().unwrap_or_else(|| c.made_short_id());
            vec![short_id.into(), c.report.clone().into()]
        },
        read: |c, cells| {
            let args: Option<String> = cells.get("args")?;
            c.short_id = match cells.get::<Option<String>>("short_id")? {
                // An export from before short IDs is read with empty ones, because its hidden words
                // would make another ID than its machine shows.
                Some(kept) => Some(kept).filter(|kept| !kept.is_empty()),
                None => Some(short_id::made(
                    &c.project,
                    c.started_ms,
                    &c.command,
                    args.as_deref(),
                    &c.id,
                )),
            };
            c.report = cells.get("report")?;
            Ok(())
        },
    },
    Newer {
        schema: UNITS_SCHEMA,
        names: &["uncommitted"],
        cells: |c| vec![c.uncommitted.into()],
        read: |c, cells| {
            c.uncommitted = cells.get("uncommitted")?;
            Ok(())
        },
    },
    Newer {
        schema: WIDTHS_SCHEMA,
        names: &["widths"],
        cells: |c| {
            let widths = c.widths.as_ref();
            vec![widths.and_then(|w| serde_json::to_string(w).ok()).into()]
        },
        read: |c, cells| {
            let widths: Option<String> = cells.get("widths")?;
            c.widths = widths.and_then(|widths| serde_json::from_str(&widths).ok());
            Ok(())
        },
    },
];

/// The newer columns of `command_target`.
pub(super) const OF_TARGET: &[Newer<TargetCost>] = &[
    Newer {
        schema: MEANS_SCHEMA,
        names: &["average_bytes"],
        cells: |t| vec![t.average_bytes.map(clamp).into()],
        read: |t, cells| {
            t.average_bytes = cells.get::<Option<i64>>("average_bytes")?.map(unsigned);
            Ok(())
        },
    },
    Newer {
        schema: OVERLAP_SCHEMA,
        names: &["overlap"],
        cells: |t| vec![t.cases.and_then(|cases| cases.overlap).into()],
        read: |t, cells| {
            let overlap = cells.get("overlap")?;
            if let Some(cases) = &mut t.cases {
                cases.overlap = overlap;
            }
            Ok(())
        },
    },
    Newer {
        schema: WAITS_SCHEMA,
        names: &["others_wait_ns"],
        cells: |t| vec![t.waits.others.map(nanos).into()],
        read: |t, cells| {
            t.waits = Waits {
                others: cells.time("others_wait_ns")?,
            };
            Ok(())
        },
    },
    Newer {
        schema: WHY_RAN_SCHEMA,
        names: &["why_ran", "ran_changed", "ran_name"],
        cells: |t| {
            let (why, changed, name) = why_ran::cells(t.why_ran.as_ref());
            vec![text(why), changed.into(), text(name)]
        },
        read: |t, cells| {
            let (why, name) = (cells.get("why_ran")?, cells.get("ran_name")?);
            t.why_ran = why_ran::read(why, cells.get("ran_changed")?, name);
            Ok(())
        },
    },
    Newer {
        schema: BUILDS_SCHEMA,
        names: &["queued_ns", "queued_for", "start_wait_ns"],
        cells: |t| {
            let held = &t.held;
            vec![
                held.queued.map(nanos).into(),
                held.queued_for.clone().into(),
                held.room.map(nanos).into(),
            ]
        },
        read: |t, cells| {
            t.held = Held {
                queued: cells.time("queued_ns")?,
                queued_for: cells.get("queued_for")?,
                room: cells.time("start_wait_ns")?,
            };
            Ok(())
        },
    },
    Newer {
        schema: RERUN_CAUSE_SCHEMA,
        names: &["rerun_cause"],
        cells: |t| {
            let json = t
                .rerun_cause
                .as_ref()
                .and_then(|c| c.to_bounded_json(serde_json::to_string));
            vec![json.into()]
        },
        read: |t, cells| {
            let text: Option<String> = cells.get("rerun_cause")?;
            t.rerun_cause = text.and_then(|s| serde_json::from_str(&s).ok());
            Ok(())
        },
    },
    Newer {
        schema: REBUILT_SCHEMA,
        names: &["rebuilt"],
        cells: |t| {
            let text = (!t.rebuilt.is_empty()).then(|| serde_json::to_string(&t.rebuilt).ok());
            vec![text.flatten().into()]
        },
        read: |t, cells| {
            if let Some(text) = cells.get::<Option<String>>("rebuilt")? {
                t.rebuilt = serde_json::from_str(&text).unwrap_or_default();
            }
            Ok(())
        },
    },
    Newer {
        schema: WRITTEN_SCHEMA,
        names: &["ram_bytes", "ram_skipped"],
        cells: |t| vec![t.ram_bytes.map(clamp).into(), t.ram_skipped.clone().into()],
        read: |t, cells| {
            t.ram_bytes = cells.get::<Option<i64>>("ram_bytes")?.map(unsigned);
            t.ram_skipped = cells.get("ram_skipped")?;
            Ok(())
        },
    },
];

/// The newer column of `command_reused`.
pub(super) const OF_REUSED: &[Newer<Reused>] = &[Newer {
    schema: WRITTEN_SCHEMA,
    names: &["saved_bytes"],
    cells: |r| vec![r.saved_bytes.map(clamp).into()],
    read: |r, cells| {
        r.saved_bytes = cells.get::<Option<i64>>("saved_bytes")?.map(unsigned);
        Ok(())
    },
}];

fn text(cell: Option<&str>) -> Value {
    cell.map(str::to_owned).into()
}

fn names<T>(all: &[Newer<T>]) -> impl Iterator<Item = (u32, &'static str)> + '_ {
    let each = |newer: &Newer<T>| (newer.schema, newer.names);
    all.iter()
        .map(each)
        .flat_map(|(schema, names)| names.iter().map(move |name| (schema, *name)))
}

/// What to select for `all` after a statement's own columns, in a store at schema `written`, which
/// lacks the newest while no command of this build has written it. `table` is empty, or the
/// table's name in the statement with its dot.
pub(super) fn select<T>(all: &[Newer<T>], table: &str, written: u32) -> String {
    let column = |(schema, name)| match written >= schema {
        true => format!(", {table}{name}"),
        false => ", NULL".to_owned(),
    };
    names(all).map(column).collect()
}

/// Writes one row of `row` into `table`: `own`, whose columns every schema has, and those of `all`
/// that a build knows whose newest step is `known`.
pub(super) fn insert<T>(
    tx: &rusqlite::Transaction<'_>,
    (table, own): (&str, &[(&str, &dyn ToSql)]),
    (all, row): (&[Newer<T>], &T),
    known: u32,
) -> rusqlite::Result<()> {
    let newer = || all.iter().filter(|newer| known >= newer.schema);
    let cells: Vec<Value> = newer().flat_map(|newer| (newer.cells)(row)).collect();
    let own_names = own.iter().map(|(name, _)| *name);
    let newer_names = newer().flat_map(|newer| newer.names.iter().copied());
    let every: Vec<&str> = own_names.chain(newer_names).collect();
    let marks = vec!["?"; every.len()].join(", ");
    let sql = format!(
        "INSERT INTO {table} ({}) VALUES ({marks})",
        every.join(", ")
    );
    let own = own.iter().map(|(_, cell)| *cell);
    let cells = own.chain(cells.iter().map(|cell| cell as &dyn ToSql));
    tx.prepare_cached(&sql)?
        .execute(rusqlite::params_from_iter(cells))?;
    Ok(())
}

/// Gives `to` what the cells of [`select`] say, the first of which is at `first`.
pub(super) fn read<T>(
    all: &'static [Newer<T>],
    (row, first): (&Row<'_>, usize),
    to: &mut T,
) -> rusqlite::Result<()> {
    let cells = Cells { row, first, all };
    all.iter().try_for_each(|newer| (newer.read)(to, &cells))
}

/// The newer cells of one row, by the names of their columns.
pub(super) struct Cells<'r, 's, T: 'static> {
    row: &'r Row<'s>,
    first: usize,
    all: &'static [Newer<T>],
}

impl<T> Cells<'_, '_, T> {
    fn at(&self, name: &str) -> rusqlite::Result<usize> {
        let place = names(self.all).position(|(_, listed)| listed == name);
        let unknown = || rusqlite::Error::InvalidColumnName(name.to_owned());
        place.map(|at| self.first + at).ok_or_else(unknown)
    }

    fn get<V: FromSql>(&self, name: &str) -> rusqlite::Result<V> {
        self.row.get(self.at(name)?)
    }

    fn time(&self, name: &str) -> rusqlite::Result<Option<Duration>> {
        duration(self.row, self.at(name)?)
    }
}
