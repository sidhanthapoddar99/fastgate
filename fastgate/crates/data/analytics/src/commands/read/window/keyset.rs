//! The list in order of starts, read along the index of starts from the anchor: the runs about it
//! and the counts, without reading the runs between.

use super::{Anchor, Bounds, Window, span};
use rusqlite::types::ToSql;
use rusqlite::{Connection, params_from_iter};

/// A place in the order: a start and an ID.
type Key = (i64, String);

pub(super) fn read(conn: &Connection, bounds: &Bounds<'_>) -> rusqlite::Result<Window> {
    let (ask, down) = (bounds.ask, bounds.ask.largest_first);
    let crossing = crossing(conn, bounds)?;
    let count = |extra: &str, more: &[&dyn ToSql]| count(conn, bounds, extra, more);
    let total = count("", &[])? + crossing.len();
    let key = match &ask.anchor {
        Anchor::Run(id) => {
            let sql = format!(
                "SELECT c.started_ms, c.id FROM command_run c WHERE {} AND c.id = ?6",
                bounds.matches()
            );
            query(conn, &sql, bounds, &[id])?.pop()
        }
        Anchor::Top | Anchor::Bottom => None,
    };
    // How many runs stand before the key; past the end for the bottom.
    let at = match (&ask.anchor, &key) {
        (Anchor::Bottom, _) => total,
        (_, None) => 0,
        (_, Some((started, id))) => {
            let (earlier, _) = sides(down);
            let ahead = count(&format!(" AND c.started_ms {earlier} ?6"), &[started])?;
            let ties = count(" AND c.started_ms = ?6 AND c.id < ?7", &[started, id])?;
            let crossed = crossing
                .iter()
                .filter(|k| before(k, (*started, id), down))
                .count();
            ahead + ties + crossed
        }
    };
    let (from, to) = span(Some(at.min(total.saturating_sub(1))), total, ask.around);
    let key = match (&ask.anchor, key) {
        (Anchor::Bottom, _) => match down {
            true => (i64::MIN, String::new()),
            false => (i64::MAX, String::new()),
        },
        (_, Some(key)) => key,
        (_, None) => match down {
            true => (i64::MAX, String::new()),
            false => (i64::MIN, String::new()),
        },
    };
    let ids = cut(conn, bounds, &key, (at, from, to))?;
    Ok(Window {
        total: total as u64,
        all: total as u64,
        offset: from as u64,
        runs: bounds.runs(conn, &ids)?,
    })
}

/// How many runs the list holds, without the words to find.
pub(super) fn count_all(conn: &Connection, bounds: &Bounds<'_>) -> rusqlite::Result<u64> {
    let n = count(conn, bounds, "", &[])? + crossing(conn, bounds)?.len();
    Ok(n as u64)
}

/// The runs that started before the range and ended in it. They are few, so they are read, and
/// the rest are counted along the index of starts.
fn crossing(conn: &Connection, bounds: &Bounds<'_>) -> rusqlite::Result<Vec<Key>> {
    let sql = format!(
        "SELECT c.started_ms, c.id FROM command_run c WHERE {} AND c.started_ms < ?2",
        bounds.matches()
    );
    query(conn, &sql, bounds, &[])
}

/// How many runs of the list started in the range and match `extra`, counted along the index.
fn count(
    conn: &Connection,
    bounds: &Bounds<'_>,
    extra: &str,
    more: &[&dyn ToSql],
) -> rusqlite::Result<usize> {
    let project = match bounds.ask.project {
        Some(_) => "c.project = ?1",
        None => "?1 IS NULL",
    };
    let sql = format!(
        "SELECT count(*) FROM command_run c
         WHERE {project} AND c.started_ms >= ?2 AND c.started_ms < ?4{}{extra}",
        bounds.counted()
    );
    let args: Vec<&dyn ToSql> = bounds
        .base
        .iter()
        .copied()
        .chain(more.iter().copied())
        .collect();
    let n: i64 = conn
        .prepare_cached(&sql)?
        .query_row(params_from_iter(args), |row| row.get(0))?;
    Ok(usize::try_from(n).unwrap_or(0))
}

/// The IDs of places `from..to`, read on both sides of `key`, which stands at place `at`.
fn cut(
    conn: &Connection,
    bounds: &Bounds<'_>,
    key: &Key,
    (at, from, to): (usize, usize, usize),
) -> rusqlite::Result<Vec<String>> {
    let down = bounds.ask.largest_first;
    let (earlier, later) = sides(down);
    let (order, back) = match down {
        true => ("DESC", "ASC"),
        false => ("ASC", "DESC"),
    };
    let matches = bounds.matches();
    let limit = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    let behind = limit(at - from.min(at));
    let sql = format!(
        "SELECT c.started_ms, c.id FROM command_run c WHERE {matches}
           AND (c.started_ms {earlier} ?6 OR (c.started_ms = ?6 AND c.id < ?7))
         ORDER BY c.started_ms {back}, c.id DESC LIMIT ?8"
    );
    let mut ids: Vec<String> = query(conn, &sql, bounds, &[&key.0, &key.1, &behind])?
        .into_iter()
        .map(|k| k.1)
        .collect();
    ids.reverse();
    let ahead = limit(to.saturating_sub(at.max(from)));
    let sql = format!(
        "SELECT c.started_ms, c.id FROM command_run c WHERE {matches}
           AND (c.started_ms {later} ?6 OR (c.started_ms = ?6 AND c.id >= ?7))
         ORDER BY c.started_ms {order}, c.id ASC LIMIT ?8"
    );
    ids.extend(
        query(conn, &sql, bounds, &[&key.0, &key.1, &ahead])?
            .into_iter()
            .map(|k| k.1),
    );
    Ok(ids)
}

/// How a start that stands before another compares to it, and one after.
fn sides(down: bool) -> (&'static str, &'static str) {
    match down {
        true => (">", "<"),
        false => ("<", ">"),
    }
}

/// Whether `a` stands before `key` in the list.
fn before(a: &Key, (started, id): (i64, &String), down: bool) -> bool {
    match a.0 == started {
        true => &a.1 < id,
        false => (a.0 > started) == down,
    }
}

fn query(
    conn: &Connection,
    sql: &str,
    bounds: &Bounds<'_>,
    more: &[&dyn ToSql],
) -> rusqlite::Result<Vec<Key>> {
    let args: Vec<&dyn ToSql> = bounds
        .base
        .iter()
        .copied()
        .chain(more.iter().copied())
        .collect();
    let mut statement = conn.prepare_cached(sql)?;
    statement
        .query_map(params_from_iter(args), |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}
