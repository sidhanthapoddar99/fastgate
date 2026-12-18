//! Reading the cases back: each case's history over the kept runs, and the failed attempts of some
//! runs.

use super::names::{self, Name, Places};
use super::pack::{Attempt, unpack};
use crate::Reader;
use crate::store::{CASE_KEYS_SCHEMA, CASE_SETS_SCHEMA};
use crate::timings::read::{query, read_error};
use crate::timings::{Failure, read::nanos};
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::time::Duration;

/// Which runs' cases to read.
#[derive(Debug, Clone, Copy)]
pub(in crate::timings) struct Scope<'a> {
    /// One project, or every one.
    pub project: Option<&'a str>,
    pub target: Option<&'a str>,
    /// The checkout whose own last outcomes are told apart.
    pub worktree: &'a str,
    /// How many of the rows older builds wrote to read: whole runs, the newest first, until they
    /// have given this many. A million of them takes seconds.
    pub older_rows: usize,
}

/// One case, named by its project, target, whether it is a whole command, its key, and, for a row
/// from before cases had keys, its shown name.
pub(in crate::timings) type Identity = (String, String, bool, Option<String>, Option<String>);

/// What the kept runs say of one case.
pub(in crate::timings) struct Attempts {
    /// The name, status and outcome of the newest attempt.
    pub case_id: String,
    pub last_status: String,
    /// Whether the newest attempt that was judged failed.
    pub last_failed: Option<bool>,
    /// The same in the checkout that the runs were read for.
    pub failed_here: Option<bool>,
    /// The times of the passed attempts, newest first. A failed one may stop early and a
    /// timed-out one stops at its cap, so neither says how long the case takes.
    pub passed: Vec<Duration>,
}

/// Every case of the scope with its history, in order of its identity.
pub(in crate::timings) fn histories(
    reader: &Reader,
    scope: Scope<'_>,
) -> fastgate_diag::Result<Vec<(Identity, Attempts)>> {
    reader.in_one_snapshot(|reader| histories_now(reader, scope))
}

fn histories_now(
    reader: &Reader,
    scope: Scope<'_>,
) -> fastgate_diag::Result<Vec<(Identity, Attempts)>> {
    let conn = reader.connection();
    let mut found = Found::default();
    let mut groups = HashMap::new();
    let mut older = 0;
    for part in parts(reader, scope)? {
        match part.kept {
            Kept::Packed(group) => {
                let names = match groups.entry(group) {
                    Entry::Occupied(known) => known.into_mut(),
                    Entry::Vacant(new) => {
                        let names = names::of_group(conn, group).map_err(read_error)?;
                        new.insert(Group {
                            places: vec![None; names.len()],
                            names,
                        })
                    }
                };
                let packed = packed(conn, &part).map_err(read_error)?;
                let attempts = unpack(&packed).ok_or_else(|| damaged(&part.run, &part.target))?;
                found.add_packed(&part, names, &attempts)?;
            }
            Kept::Rows(table) if older < scope.older_rows => {
                older += found.add_rows(conn, &part, table).map_err(read_error)?;
            }
            Kept::Rows(_) => {}
        }
    }
    Ok(found.in_order())
}

/// The cases of one target in one run.
struct Part {
    project: String,
    target: String,
    run: String,
    started_ms: i64,
    here: bool,
    kept: Kept,
}

/// How a run keeps its cases.
enum Kept {
    /// Packed, with the names of this group.
    Packed(i64),
    /// A row per case in this table, from an older build.
    Rows(&'static str),
}

/// The parts in the scope, newest run first.
fn parts(reader: &Reader, scope: Scope<'_>) -> fastgate_diag::Result<Vec<Part>> {
    let written = reader.schema().written;
    let args = [
        scope.project.unwrap_or(""),
        scope.target.unwrap_or(""),
        scope.worktree,
    ];
    let mut parts = Vec::new();
    // Naming the project in its own condition lets SQLite take the project's index.
    let project = if scope.project.is_some() {
        "r.project = ?1"
    } else {
        "?1 = ''"
    };
    let mut read = |sql: &str, kept: &dyn Fn(Option<i64>) -> Kept| {
        let rows = query(reader, sql, &args, |row| {
            Ok(Part {
                project: row.get(0)?,
                target: row.get(1)?,
                run: row.get(2)?,
                started_ms: row.get(3)?,
                here: row.get(4)?,
                kept: kept(row.get(5)?),
            })
        })?;
        parts.extend(rows);
        Ok::<_, Box<fastgate_diag::Diagnostic>>(())
    };
    if written >= CASE_SETS_SCHEMA {
        read(
            &format!(
                "SELECT r.project, s.target, r.id, r.started_ms, r.worktree = ?3, s.group_id
                 FROM run r JOIN case_set s ON s.run_id = r.id
                 WHERE {project} AND (?2 = '' OR s.target = ?2)"
            ),
            &|group| Kept::Packed(group.unwrap_or_default()),
        )?;
    }
    for table in older_tables(written) {
        read(&older_parts(table, project, written), &|_| {
            Kept::Rows(table)
        })?;
    }
    parts.sort_by(|a, b| (b.started_ms, &b.run).cmp(&(a.started_ms, &a.run)));
    Ok(parts)
}

fn older_tables(written: u32) -> impl Iterator<Item = &'static str> {
    let keyed = (written >= CASE_KEYS_SCHEMA).then_some("keyed_case_run");
    keyed.into_iter().chain(["case_run"])
}

/// The runs and targets with rows in `table` that are not packed yet. It asks for each run's next
/// target in the table's key, so it never walks the rows.
fn older_parts(table: &str, project: &str, written: u32) -> String {
    let unpacked = unpacked("p.run_id", "p.target", written);
    format!(
        "WITH RECURSIVE p (run_id, target) AS (
             SELECT r.id, (SELECT min(k.target) FROM {table} k WHERE k.run_id = r.id)
             FROM run r WHERE {project}
             UNION ALL
             SELECT p.run_id, (SELECT min(k.target) FROM {table} k
                               WHERE k.run_id = p.run_id AND k.target > p.target)
             FROM p WHERE p.target IS NOT NULL
         )
         SELECT r.project, p.target, r.id, r.started_ms, r.worktree = ?3, NULL
         FROM p JOIN run r ON r.id = p.run_id
         WHERE p.target IS NOT NULL AND (?2 = '' OR p.target = ?2) AND {unpacked}"
    )
}

/// The condition that this target of this run is not packed, so its older rows still count.
pub(super) fn unpacked(run: &str, target: &str, written: u32) -> String {
    if written < CASE_SETS_SCHEMA {
        return "1".to_owned();
    }
    format!("NOT EXISTS (SELECT 1 FROM case_set s WHERE s.run_id = {run} AND s.target = {target})")
}

fn packed(conn: &Connection, part: &Part) -> rusqlite::Result<Vec<u8>> {
    conn.prepare_cached("SELECT packed FROM case_set WHERE run_id = ?1 AND target = ?2")?
        .query_row([&part.run, &part.target], |row| row.get(0))
}

/// A target's names, each with the place of its case among the ones found.
struct Group {
    names: Vec<Name>,
    places: Vec<Option<usize>>,
}

/// The cases found so far, from the newest run down.
#[derive(Default)]
struct Found {
    places: HashMap<Identity, usize>,
    cases: Vec<Attempts>,
}

impl Found {
    fn add_packed(
        &mut self,
        part: &Part,
        group: &mut Group,
        attempts: &[Attempt<'_>],
    ) -> fastgate_diag::Result<()> {
        let mut places = Places::new(&group.names);
        // A case's attempts are one after the other, and its last one is its newest.
        for attempts in attempts.chunk_by(|a, b| a.number == b.number) {
            let at = places
                .of(attempts[0].number)
                .ok_or_else(|| damaged(&part.run, &part.target))?;
            let name = &group.names[at];
            for attempt in attempts.iter().rev() {
                let case = *group.places[at].get_or_insert_with(|| {
                    let key = Some(name.key.clone());
                    self.place(part, name.whole, key, None, &name.id, &attempt.status)
                });
                self.cases[case].add(&attempt.status, attempt.duration(), part.here);
            }
        }
        Ok(())
    }

    /// Adds the rows of one part, and says how many there were.
    fn add_rows(&mut self, conn: &Connection, part: &Part, table: &str) -> rusqlite::Result<usize> {
        let key = match table {
            "case_run" => "NULL",
            _ => "case_key",
        };
        let mut read = conn.prepare_cached(&format!(
            "SELECT whole, {key}, case_id, status, duration_ns FROM {table}
             WHERE run_id = ?1 AND target = ?2 ORDER BY attempt DESC"
        ))?;
        let mut rows = read.query([&part.run, &part.target])?;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            let key: Option<String> = row.get(1)?;
            let id: String = row.get(2)?;
            let status: String = row.get(3)?;
            // A row with no key is told apart by the name it shows.
            let shown = key.is_none().then(|| id.clone());
            let case = self.place(part, row.get(0)?, key, shown, &id, &status);
            let time: Option<i64> = row.get(4)?;
            self.cases[case].add(&status, time.map(nanos), part.here);
            count += 1;
        }
        Ok(count)
    }

    /// The place of a case, which its first and so newest attempt makes.
    fn place(
        &mut self,
        part: &Part,
        whole: bool,
        key: Option<String>,
        shown: Option<String>,
        id: &str,
        status: &str,
    ) -> usize {
        let identity = (part.project.clone(), part.target.clone(), whole, key, shown);
        let cases = &mut self.cases;
        *self.places.entry(identity).or_insert_with(|| {
            cases.push(Attempts {
                case_id: id.to_owned(),
                last_status: status.to_owned(),
                last_failed: None,
                failed_here: None,
                passed: Vec::new(),
            });
            cases.len() - 1
        })
    }

    fn in_order(self) -> Vec<(Identity, Attempts)> {
        let mut cases: Vec<_> = self.cases.into_iter().map(Some).collect();
        let named = self.places.into_iter();
        let mut all: Vec<_> = named
            .filter_map(|(identity, at)| Some((identity, cases[at].take()?)))
            .collect();
        all.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        all
    }
}

impl Attempts {
    fn add(&mut self, status: &str, time: Option<Duration>, here: bool) {
        let failed = match status {
            crate::outcome::PASSED => Some(false),
            crate::outcome::FAILED => Some(true),
            _ => None,
        };
        self.last_failed = self.last_failed.or(failed);
        self.failed_here = self.failed_here.or(failed.filter(|_| here));
        self.passed.extend(time.filter(|_| failed == Some(false)));
    }
}

/// The failed attempts of the runs `ids`, each with its run's ID, in order of target, name and
/// attempt. Few enough `ids` to be one query's parameters.
pub(in crate::timings) fn failures(
    reader: &Reader,
    ids: &[&str],
) -> fastgate_diag::Result<Vec<(String, Failure)>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let written = reader.schema().written;
    let list = (1..=ids.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut found = Vec::new();
    for table in older_tables(written) {
        let unpacked = unpacked("k.run_id", "k.target", written);
        let rows = query(
            reader,
            &format!(
                "SELECT k.run_id, k.target, k.case_id, k.attempt, k.duration_ns FROM {table} k
                 WHERE k.run_id IN ({list}) AND k.status = 'failed' AND {unpacked}"
            ),
            ids,
            |row| {
                let ns: Option<i64> = row.get(4)?;
                let failure = Failure {
                    target: row.get(1)?,
                    case_id: row.get(2)?,
                    attempt: row.get(3)?,
                    duration: ns.map(nanos),
                };
                Ok((row.get(0)?, failure))
            },
        )?;
        found.extend(rows);
    }
    if written >= CASE_SETS_SCHEMA {
        packed_failures(reader, &list, ids, &mut found)?;
    }
    found.sort_by(|(_, a), (_, b)| {
        (&a.target, &a.case_id, a.attempt).cmp(&(&b.target, &b.case_id, b.attempt))
    });
    Ok(found)
}

fn packed_failures(
    reader: &Reader,
    list: &str,
    ids: &[&str],
    found: &mut Vec<(String, Failure)>,
) -> fastgate_diag::Result<()> {
    let sets = query(
        reader,
        &format!(
            "SELECT run_id, target, group_id, packed FROM case_set
             WHERE run_id IN ({list}) AND failed > 0"
        ),
        ids,
        |row| {
            let set: (String, String, i64, Vec<u8>) =
                (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
            Ok(set)
        },
    )?;
    for (run, target, group, packed) in sets {
        let attempts = unpack(&packed).ok_or_else(|| damaged(&run, &target))?;
        for attempt in attempts
            .iter()
            .filter(|a| a.status == crate::outcome::FAILED)
        {
            let case_id = name_of(reader.connection(), group, attempt.number)
                .map_err(read_error)?
                .ok_or_else(|| damaged(&run, &target))?;
            let failure = Failure {
                target: target.clone(),
                case_id,
                attempt: attempt.attempt,
                duration: attempt.duration(),
            };
            found.push((run.clone(), failure));
        }
    }
    Ok(())
}

fn name_of(conn: &Connection, group: i64, number: u32) -> rusqlite::Result<Option<String>> {
    conn.prepare_cached("SELECT case_id FROM case_name WHERE group_id = ?1 AND number = ?2")?
        .query_row((group, number), |row| row.get(0))
        .optional()
}

/// A packed value that cannot be read, or that names a case the store does not.
pub(super) fn damaged(run: &str, target: &str) -> Box<fastgate_diag::Diagnostic> {
    fastgate_diag::Diagnostic::error(
        &fastgate_diag::codes::home::STORE_OPEN,
        format!("the cases of `{target}` in run `{run}` cannot be read from the store"),
    )
    .boxed()
}
