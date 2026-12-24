//! One bounded sample of a project's full, measured runs for advisory analytics.

mod checkpoint;
mod record;

pub use record::Record;

use super::cases::{Known, passed_first_attempts};
use super::read::query;
use super::{CaseRow, Completion, TargetRow, TestTimes, test_times};
use crate::Reader;
use crate::commands::{Waits, duration};
use crate::outcome;
use crate::store::{COMPLETION_SCHEMA, MIGRATIONS, TIMINGS_SCHEMA, WAITS_SCHEMA};
use fastgate_store::Area;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

/// Preserve enough history for two median windows, without walking every retained attempt.
const RUN_WINDOW: usize = 12;
/// A busy or oversized history must never stall the command completion path.
const QUERY_STEPS: i32 = 1_000;
const TARGET_ROWS: &str = "512";
const MAX_CURRENT_TARGETS: usize = 512;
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

/// Exact settled timing rows still awaiting delivery and the existing store transaction.
#[derive(Clone, Copy)]
pub struct CurrentRun<'a> {
    pub id: &'a str,
    pub started_ms: i64,
    pub width: u32,
    pub filtered: bool,
    pub over_full: bool,
    pub targets: &'a [TargetRow],
    pub cases: &'a [CaseRow],
}

/// An absent store still allows in-memory measurements. No input is persisted here.
pub fn read(
    home: &Path,
    project: &str,
    deadline: Instant,
    checkpointed_only: bool,
    current: &[CurrentRun<'_>],
) -> fastgate_diag::Result<History> {
    let path = Area::Store.path(home);
    let present = match std::fs::symlink_metadata(&path) {
        Ok(_) => true,
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => false,
        Err(why) => {
            return Err(limit(&format!(
                "the insight timing store could not be found: {why}"
            )));
        }
    };
    if !present {
        let targets = by_target(current_observations(current)?);
        return Ok(History {
            targets: collect_cases(targets, (None, current), (CASE_ROWS, deadline))?,
        });
    }
    let read = || read_store(&path, project, deadline, checkpointed_only, current);
    if checkpointed_only {
        checkpoint::guarded(&path, read)
    } else {
        read()
    }
}

fn read_store(
    path: &Path,
    project: &str,
    deadline: Instant,
    checkpointed_only: bool,
    current: &[CurrentRun<'_>],
) -> fastgate_diag::Result<History> {
    let mut reader = if checkpointed_only {
        Reader::open_immutable(path, MIGRATIONS)?
    } else {
        Reader::open_wait(path, MIGRATIONS, Duration::ZERO)?
    };
    reader
        .connection_mut()
        .progress_handler(QUERY_STEPS, Some(move || Instant::now() >= deadline))
        .map_err(|_| limit("insight timing scan could not install its deadline"))?;
    reader.in_one_snapshot(|reader| snapshot(reader, project, current, deadline))
}

fn snapshot(
    reader: &Reader,
    project: &str,
    current: &[CurrentRun<'_>],
    deadline: Instant,
) -> fastgate_diag::Result<History> {
    let schema = reader.schema().written;
    let mut records = record::records(reader, project)?;
    let mut observations = current_observations(current)?;
    if schema >= TIMINGS_SCHEMA {
        let fresh_ids: BTreeSet<&str> = current.iter().map(|run| run.id).collect();
        observations.extend(
            target_history(reader, project, schema)?
                .into_iter()
                .filter(|row| !fresh_ids.contains(row.run.id.as_str())),
        );
    }
    let mut targets = by_target(observations);
    for (name, target) in &mut targets {
        target.record = records.remove(name);
    }
    Ok(History {
        targets: collect_cases(targets, (Some(reader), current), (CASE_ROWS, deadline))?,
    })
}

/// Gives the targets the times of their cases, as long as there is room for more rows: first those
/// of each target's newest run, then of the one before it, and so on. So a project with very many
/// cases has the times of fewer runs, and still those of each target.
fn collect_cases(
    targets: BTreeMap<String, Target>,
    from: (Option<&Reader>, &[CurrentRun<'_>]),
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
            let Some(rows) = sampled.rows(run, &target.name, from, room)? else {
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
    /// `None` when they are more than there is room for.
    fn rows(
        &mut self,
        run: &Run,
        target: &str,
        (store, current): (Option<&Reader>, &[CurrentRun<'_>]),
        room: usize,
    ) -> fastgate_diag::Result<Option<Vec<Timed>>> {
        if let Some(row) = current.iter().find(|row| row.id == run.id) {
            return Ok(current_cases(row, target, room));
        }
        match store {
            Some(reader) => cases_for_run(reader, &run.id, target, &mut self.known, room),
            None => Ok(Some(Vec::new())),
        }
    }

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

fn target_history(
    reader: &Reader,
    project: &str,
    schema: u32,
) -> fastgate_diag::Result<Vec<Observation>> {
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

/// The coordinator may finish multiple targets at once. Avoid assigning an invocation's shared
/// width to the individual target unless that target was the only one in the timing record.
fn current_observations(current: &[CurrentRun<'_>]) -> fastgate_diag::Result<Vec<Observation>> {
    let mut observations = Vec::new();
    for run in current {
        let width = (run.targets.len() == 1 && run.width != 0).then_some(run.width);
        for target in run.targets {
            if observations.len() >= MAX_CURRENT_TARGETS {
                return Err(limit("current work exceeded the insight target row limit"));
            }
            if target.completion != Completion::Complete
                || target.wall.is_zero()
                || !matches!(target.status.as_str(), outcome::PASSED | outcome::FAILED)
            {
                continue;
            }
            observations.push(Observation {
                target: target.target.clone(),
                width,
                run: Run {
                    id: run.id.to_owned(),
                    started_ms: run.started_ms,
                    wall_ms: duration_ms(target.wall),
                    waits: target.waits,
                    tests: target.tests.clone(),
                    log: target.log.clone(),
                    tool: target.tool.clone(),
                },
                red: target.status != outcome::PASSED,
                full_pass: target.status == outcome::PASSED && !run.filtered && !run.over_full,
            });
        }
    }
    Ok(observations)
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

fn current_cases(run: &CurrentRun<'_>, target: &str, room: usize) -> Option<Vec<Timed>> {
    let rows: Vec<_> = run
        .cases
        .iter()
        .filter(|case| {
            case.target == target && !case.whole && case.attempt == 1 && case.status == "passed"
        })
        .filter_map(|case| {
            let duration = case.duration?;
            Some((
                case.case_key.clone(),
                case.case_id.clone(),
                duration_ms(duration),
            ))
        })
        .take(room.saturating_add(1))
        .collect();
    (rows.len() <= room).then_some(rows)
}

fn cases_for_run(
    reader: &Reader,
    id: &str,
    target: &str,
    known: &mut Known,
    room: usize,
) -> fastgate_diag::Result<Option<Vec<Timed>>> {
    let rows = passed_first_attempts(reader, (id, target), known, room)?;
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
