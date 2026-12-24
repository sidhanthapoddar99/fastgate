//! A window of the kept runs as the list of runs orders them: the runs of one project or of all
//! that ended in a range, read about one run's place, so the list never reads every run at once.

mod keyset;

use super::recent::{columns, command, listed};
use super::today;
use crate::Reader;
use crate::commands::Command;
use crate::store::{ASKED_SCHEMA, COMMANDS_SCHEMA, STARTER_SCHEMA};
use fastgate_diag::{Diagnostic, codes::home as code};
use rusqlite::types::{ToSql, Value};
use rusqlite::{Connection, params_from_iter};
use std::cmp::Ordering;

/// What the list asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowAsk {
    /// One project, or every one.
    pub project: Option<String>,
    /// When the range's first day starts: a run is in it when it ended then or later.
    pub since_ms: i64,
    pub by: By,
    pub largest_first: bool,
    /// Each word must be found in a run.
    pub find: Vec<Find>,
    pub anchor: Anchor,
    /// How many runs to read on each side of the anchor.
    pub around: usize,
    /// Whether runs given `--filter` or `--case` are in the list.
    pub narrowed: bool,
    /// Projects whose runs are left out of the list and of its counts.
    pub without: Vec<String>,
}

/// What the runs are ordered by. Runs that tie stand newest first, then by ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Started,
    Project,
    Whole,
    /// What a run's targets wrote, unknown when any target's is; unknown stands last both ways.
    Wrote,
}

/// One word to find, in lower case, with the worktrees it names by a word the store does not keep,
/// such as `main`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Find {
    pub word: String,
    pub worktrees: Vec<String>,
}

/// Where the window stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Anchor {
    Top,
    Bottom,
    /// About this run; at the top when it is not in the list.
    Run(String),
}

/// A part of the list, whole.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Window {
    /// How many runs the list holds.
    pub total: u64,
    /// How many it would hold without the words to find.
    pub all: u64,
    /// The place of the first of `runs` in the list.
    pub offset: u64,
    pub runs: Vec<Command>,
}

/// The window `ask` names, of the runs that started before today ends at `now_ms`. `None` for a
/// store that keeps no commands yet.
pub fn window(
    reader: &Reader,
    now_ms: i64,
    ask: &WindowAsk,
) -> fastgate_diag::Result<Option<Window>> {
    let written = reader.schema().written;
    if written < COMMANDS_SCHEMA {
        return Ok(None);
    }
    reader.in_one_snapshot(|reader| {
        read(reader.connection(), written, now_ms, ask)
            .map(Some)
            .map_err(|e| {
                let cause = format!("reading a window of the kept runs failed: {e}");
                Diagnostic::error(&code::STORE_OPEN, cause).boxed()
            })
    })
}

fn read(conn: &Connection, written: u32, now_ms: i64, ask: &WindowAsk) -> rusqlite::Result<Window> {
    let before_ms = today(conn, now_ms)?.ends_ms;
    // A run that ended in the range started at most the longest run's time before it.
    let longest_ns: Option<i64> =
        conn.query_row("SELECT max(whole_ns) FROM command_run", [], |row| {
            row.get(0)
        })?;
    let reach_ms = ask
        .since_ms
        .saturating_sub(longest_ns.unwrap_or(0) / 1_000_000 + 1);
    let without = list(&ask.without);
    let bounds = Bounds {
        ask,
        written,
        base: [
            &ask.project as &dyn ToSql,
            &ask.since_ms,
            &reach_ms,
            &before_ms,
            &without,
        ],
    };
    match ask.by == By::Started && ask.find.is_empty() {
        true => keyset::read(conn, &bounds),
        false => sorted(conn, &bounds),
    }
}

/// The list's runs in SQL: `?1` the project, `?2` the range's start, `?3` how early a run in it can
/// have started, `?4` the end of today, `?5` the projects left out as a JSON list.
struct Bounds<'a> {
    ask: &'a WindowAsk,
    written: u32,
    base: [&'a dyn ToSql; 5],
}

impl Bounds<'_> {
    /// Of `command_run c`.
    fn matches(&self) -> String {
        let project = match self.ask.project {
            Some(_) => "c.project = ?1",
            None => "?1 IS NULL",
        };
        format!(
            "{project} AND c.started_ms >= ?3 AND c.started_ms < ?4
             AND c.started_ms + c.whole_ns / 1000000 >= ?2{}",
            self.counted()
        )
    }

    /// Of `command_run c`: without narrowed runs, those given `--filter` or `--case`, unless asked,
    /// and without the projects left out.
    fn counted(&self) -> String {
        let full = match self.ask.narrowed {
            true => "",
            false => " AND c.filter IS NULL",
        };
        // Without a project to leave out, no run's project is read.
        let kept = match self.ask.without.is_empty() {
            true => "?5 = '[]'",
            false => "c.project NOT IN (SELECT value FROM json_each(?5))",
        };
        format!("{full} AND {kept}")
    }

    /// The whole runs with these IDs, in this order.
    fn runs(&self, conn: &Connection, ids: &[String]) -> rusqlite::Result<Vec<Command>> {
        let sql = format!(
            "SELECT {} FROM command_run c WHERE c.id = ?1",
            columns(self.written)
        );
        let mut statement = conn.prepare_cached(&sql)?;
        let heads = ids
            .iter()
            .map(|id| statement.query_row([id], command))
            .collect::<rusqlite::Result<Vec<_>>>()?;
        listed(conn, self.written, heads)
    }
}

/// As SQLite's `json_each` takes them.
pub(super) fn list(names: &[String]) -> String {
    serde_json::to_string(names).unwrap_or_else(|_| "[]".to_owned())
}

/// What a run is found by, for each word from parameter `first` on: the word, then a JSON list of
/// the worktrees it names.
fn found(written: u32, words: usize, first: usize) -> String {
    let newest = |schema, column: &'static str| match written >= schema {
        true => column,
        false => "''",
    };
    let starter = match written >= STARTER_SCHEMA {
        true => {
            "CASE c.started_by WHEN 'agent' THEN coalesce(c.agent, 'unknown') WHEN 'person' THEN 'you'
               WHEN 'ci' THEN 'CI' WHEN 'script' THEN 'script' ELSE 'unknown' END"
        }
        false => "'unknown'",
    };
    let text = format!(
        "lower(c.project || ' ' || c.command || ' ' || c.worktree || ' ' || coalesce(c.commit_id, '')
           || ' ' || coalesce(c.filter, '') || ' ' || coalesce({}, '') || ' ' || {starter} || ' ' ||
           CASE c.exit WHEN 0 THEN 'passed' WHEN 1 THEN 'failed' WHEN 130 THEN 'stopped'
             ELSE 'not run' END)",
        newest(ASKED_SCHEMA, "c.args"),
    );
    (0..words)
        .map(|n| {
            let (word, trees) = (first + 2 * n, first + 2 * n + 1);
            let named = |table: &str| {
                format!(
                    "EXISTS (SELECT 1 FROM {table} x WHERE x.command_id = c.id
                       AND instr(lower(x.target), ?{word}) > 0)"
                )
            };
            format!(
                " AND (instr({text}, ?{word}) > 0
                   OR c.worktree IN (SELECT value FROM json_each(?{trees}))
                   OR {} OR {} OR {})",
                named("command_target"),
                named("command_reused"),
                named("command_failure"),
            )
        })
        .collect()
}

/// One run's place in the order: its value, its start and its ID.
struct Entry {
    id: String,
    started_ms: i64,
    value: Value,
}

/// Every run of the list in its order, read once, and the window cut from it.
fn sorted(conn: &Connection, bounds: &Bounds<'_>) -> rusqlite::Result<Window> {
    let ask = bounds.ask;
    let value = match ask.by {
        By::Started => "c.started_ms",
        By::Project => "lower(c.project)",
        By::Whole => "c.whole_ns",
        By::Wrote => {
            "(SELECT CASE WHEN count(*) > 0 AND count(t.write_bytes) = count(*)
               THEN sum(t.write_bytes) END FROM command_target t WHERE t.command_id = c.id)"
        }
    };
    let sql = format!(
        "SELECT c.id, c.started_ms, {value} FROM command_run c WHERE {}{}",
        bounds.matches(),
        found(bounds.written, ask.find.len(), 6),
    );
    let trees: Vec<String> = ask.find.iter().map(|f| list(&f.worktrees)).collect();
    let mut args: Vec<&dyn ToSql> = bounds.base.to_vec();
    for (f, trees) in ask.find.iter().zip(&trees) {
        args.extend([&f.word as &dyn ToSql, trees]);
    }
    let mut statement = conn.prepare(&sql)?;
    let mut entries = statement
        .query_map(params_from_iter(args), |row| {
            Ok(Entry {
                id: row.get(0)?,
                started_ms: row.get(1)?,
                value: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    entries.sort_by(|a, b| order(a, b, ask.largest_first));
    let at = match &ask.anchor {
        Anchor::Run(id) => entries.iter().position(|e| &e.id == id),
        Anchor::Top => None,
        Anchor::Bottom => Some(entries.len().saturating_sub(1)),
    };
    let (from, to) = span(at, entries.len(), ask.around);
    let ids: Vec<String> = entries[from..to].iter().map(|e| e.id.clone()).collect();
    let all = match ask.find.is_empty() {
        true => entries.len() as u64,
        false => keyset::count_all(conn, bounds)?,
    };
    Ok(Window {
        total: entries.len() as u64,
        all,
        offset: from as u64,
        runs: bounds.runs(conn, &ids)?,
    })
}

/// The runs to read about the run at `at` of `len`, or from the top: `around` on each side, or
/// twice that from an end.
fn span(at: Option<usize>, len: usize, around: usize) -> (usize, usize) {
    let at = at.unwrap_or(0);
    let from = at
        .saturating_sub(around)
        .min(len.saturating_sub(2 * around + 1));
    (from, (from + 2 * around + 1).min(len))
}

/// An unknown value stands last both ways; runs that tie stand newest first, then by ID.
fn order(a: &Entry, b: &Entry, largest_first: bool) -> Ordering {
    let by_value = match (&a.value, &b.value) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, _) => Ordering::Greater,
        (_, Value::Null) => Ordering::Less,
        (x, y) if largest_first => compare(y, x),
        (x, y) => compare(x, y),
    };
    by_value
        .then_with(|| b.started_ms.cmp(&a.started_ms))
        .then_with(|| a.id.cmp(&b.id))
}

fn compare(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Integer(a), Value::Integer(b)) => a.cmp(b),
        (Value::Text(a), Value::Text(b)) => a.cmp(b),
        _ => Ordering::Equal,
    }
}
