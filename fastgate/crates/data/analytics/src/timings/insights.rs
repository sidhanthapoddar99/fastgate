//! One bounded sample of a project's full, measured runs for advisory analytics.

mod record;

pub use record::Record;

use super::cases::{Known, passed_first_attempts};
use super::read::query;
use super::{TestTimes, open_reader_within, test_times};
use crate::Reader;
use crate::commands::{Waits, duration};
use crate::store::{COMPLETION_SCHEMA, WAITS_SCHEMA};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

/// Preserve enough history for two median windows, without walking every retained attempt.
const RUN_WINDOW: usize = 12;
/// A busy or oversized history must never stall who asks.
const QUERY_STEPS: i32 = 1_000;
const TARGET_ROWS: &str = "512";
const CASE_ROWS: usize = 75_000;

#[derive(Default)]
pub struct History {
    pub targets: Vec<Target>,
}

#[derive(Default)]
pub struct Target {
    pub name: String,
    pub width: Option<u32>,
    /// Full observations at the newest observed width, newest first.
    pub runs: Vec<Run>,
    /// Output evidence from completed runs, including failed and filtered attempts.
    pub log_runs: Vec<Run>,
    pub cases: Vec<Case>,
    /// How many of `runs`, the newest first, have the times of their cases there.
    pub case_runs: usize,
    /// One of the newest runs was red, a filtered one with them.
    pub red: bool,
    /// Its last weeks, as far as the store has added them up.
    pub record: Option<Record>,
}

#[derive(Clone)]
pub struct Run {
    pub id: String,
    /// When it started, in milliseconds since the Unix epoch.
    pub started_ms: i64,
    pub tool: Option<String>,
    pub wall_ms: u64,
    pub waits: Waits,
    pub tests: TestTimes,
    pub log: Option<String>,
}

pub struct Case {
    pub name: String,
    pub millis: Vec<u64>,
}

/// An absent store has no history.
pub fn read(home: &Path, project: &str, deadline: Instant) -> fastgate_diag::Result<History> {
    let wait = deadline.saturating_duration_since(Instant::now());
    let Some(mut reader) = open_reader_within(home, wait)? else {
        return Ok(History::default());
    };
    reader
        .connection_mut()
        .progress_handler(QUERY_STEPS, Some(move || Instant::now() >= deadline))
        .map_err(|_| limit("insight timing scan could not install its deadline"))?;
    reader.in_one_snapshot(|reader| snapshot(reader, project, deadline))
}

fn snapshot(reader: &Reader, project: &str, deadline: Instant) -> fastgate_diag::Result<History> {
    let mut records = record::records(reader, project)?;
    let mut targets = by_target(target_history(reader, project)?);
    for (name, target) in &mut targets {
        target.record = records.remove(name);
    }
    Ok(History {
        targets: collect_cases(targets, reader, (CASE_ROWS, deadline))?,
    })
}

/// Gives the targets the times of their cases, as long as there is room for more rows: first those
/// of each target's newest run, then of the one before it, and so on. So a project with very many
/// cases has the times of fewer runs, and still those of each target.
fn collect_cases(
    targets: BTreeMap<String, Target>,
    reader: &Reader,
    (mut room, deadline): (usize, Instant),
) -> fastgate_diag::Result<Vec<Target>> {
    let mut all: Vec<_> = targets
        .into_values()
        .map(|target| (target, Sampled::default()))
        .collect();
    for at in 0..RUN_WINDOW {
        for (target, sampled) in &mut all {
            let Some(run) = target.runs.get(at).filter(|_| !sampled.full) else {
                continue;
            };
            if Instant::now() >= deadline {
                return Err(limit("insight timing scan reached its deadline"));
            }
            let of = (run.id.as_str(), target.name.as_str());
            let Some(rows) = cases_for_run(reader, of, &mut sampled.known, room)? else {
                sampled.full = true;
                continue;
            };
            room = room.saturating_sub(rows.len());
            sampled.add(rows);
        }
    }
    let done = |(mut target, sampled): (Target, Sampled)| {
        target.case_runs = sampled.runs;
        target.cases = sampled.cases.into_values().collect();
        target
    };
    Ok(all.into_iter().map(done).collect())
}

/// The cases of one target's newest run, with their times in the runs that were read.
#[derive(Default)]
struct Sampled {
    cases: BTreeMap<String, Case>,
    known: Known,
    runs: usize,
    /// No run before the ones that were read is read any more.
    full: bool,
}

impl Sampled {
    fn add(&mut self, rows: Vec<Timed>) {
        let newest = self.runs == 0;
        self.runs += 1;
        let mut seen = BTreeSet::new();
        for (key, name, millis) in rows {
            if !seen.insert(key.clone()) {
                continue;
            }
            if newest {
                let millis = vec![millis];
                self.cases.insert(key, Case { name, millis });
            } else if let Some(case) = self.cases.get_mut(&key) {
                case.millis.push(millis);
            }
        }
    }
}

/// A case's key, its name and its time.
type Timed = (String, String, u64);

fn target_history(reader: &Reader, project: &str) -> fastgate_diag::Result<Vec<Observation>> {
    let schema = reader.schema().written;
    let completion = if schema >= COMPLETION_SCHEMA {
        "AND t.completion = 'complete'"
    } else {
        ""
    };
    let waits = if schema >= WAITS_SCHEMA {
        "t.others_wait_ns, t.broker_wait_ns"
    } else {
        "NULL, NULL"
    };
    query(
        reader,
        &format!(
            "SELECT t.target, r.id,
             CASE WHEN (SELECT COUNT(*) FROM target_run WHERE run_id = r.id) = 1
                 THEN r.width ELSE NULL END,
             t.wall_ns, t.log, t.tool, t.status = 'passed', r.filter IS NULL AND r.over_full = 0,
             {waits}, r.started_ms, {tests}
             FROM run r JOIN target_run t ON r.id = t.run_id
             WHERE r.project = ?1 AND r.width > 0
             AND t.status IN ('passed', 'failed') AND t.wall_ns > 0 {completion}
             ORDER BY r.started_ms DESC, r.id DESC LIMIT ?2",
            tests = test_times::columns(schema),
        ),
        &[project, TARGET_ROWS],
        |row| {
            Ok(Observation {
                target: row.get(0)?,
                width: row.get(2)?,
                run: Run {
                    id: row.get(1)?,
                    wall_ms: millis(row.get(3)?),
                    waits: Waits {
                        others: duration(row, 8)?,
                        broker: duration(row, 9)?,
                    },
                    log: row.get(4)?,
                    tool: row.get(5)?,
                    started_ms: row.get(10)?,
                    tests: TestTimes::read(row, 11)?,
                },
                red: !row.get::<_, bool>(6)?,
                full_pass: row.get::<_, bool>(6)? && row.get::<_, bool>(7)?,
            })
        },
    )
}

struct Observation {
    target: String,
    width: Option<u32>,
    run: Run,
    red: bool,
    full_pass: bool,
}

fn by_target(rows: Vec<Observation>) -> BTreeMap<String, Target> {
    let mut targets = BTreeMap::<_, Target>::new();
    for row in rows {
        let name = row.target;
        let target = targets.entry(name.clone()).or_insert_with(|| Target {
            name,
            ..Target::default()
        });
        target.red |= row.red;
        let observation = row.run;
        if target.log_runs.len() < RUN_WINDOW {
            target.log_runs.push(observation.clone());
        }
        if !row.full_pass {
            continue;
        }
        if target.runs.is_empty() {
            target.width = row.width;
        }
        let same_runner = target
            .runs
            .first()
            .is_none_or(|r| r.tool == observation.tool);
        if target.width == row.width && same_runner && target.runs.len() < RUN_WINDOW {
            target.runs.push(observation);
        }
    }
    targets
}

/// `None` when they are more than there is room for.
fn cases_for_run(
    reader: &Reader,
    of: (&str, &str),
    known: &mut Known,
    room: usize,
) -> fastgate_diag::Result<Option<Vec<Timed>>> {
    let rows = passed_first_attempts(reader, of, known, room)?;
    let timed = |(key, name, time)| (key, name, duration_ms(time));
    Ok(rows.map(|rows| rows.into_iter().map(timed).collect()))
}

fn millis(nanos: i64) -> u64 {
    duration_ms(Duration::from_nanos(
        u64::try_from(nanos).unwrap_or_default(),
    ))
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos().div_ceil(1_000_000)).unwrap_or(u64::MAX)
}

fn limit(message: &str) -> Box<fastgate_diag::Diagnostic> {
    fastgate_diag::Diagnostic::error(&fastgate_diag::codes::home::STORE_OPEN, message).into()
}

#[cfg(test)]
mod tests;
