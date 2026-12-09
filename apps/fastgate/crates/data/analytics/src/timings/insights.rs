//! One bounded sample of a project's full, measured runs for advisory analytics.

mod checkpoint;

use super::read::query;
use super::{CaseRow, Completion, TargetRow};
use crate::Reader;
use crate::store::{COMPLETION_SCHEMA, MIGRATIONS, TIMINGS_SCHEMA};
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
}

#[derive(Clone)]
pub struct Run {
    pub id: String,
    pub tool: Option<String>,
    pub wall_ms: u64,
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
            targets: collect_cases(targets, None, current, deadline)?,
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
    let schema = reader.schema()?.written;
    let mut observations = current_observations(current)?;
    if schema >= TIMINGS_SCHEMA {
        let fresh_ids: BTreeSet<&str> = current.iter().map(|run| run.id).collect();
        observations.extend(
            target_history(reader, project, schema)?
                .into_iter()
                .filter(|row| !fresh_ids.contains(row.run.id.as_str())),
        );
    }
    let targets = by_target(observations);
    Ok(History {
        targets: collect_cases(targets, Some((reader, schema)), current, deadline)?,
    })
}

fn collect_cases(
    mut targets: BTreeMap<String, Target>,
    store: Option<(&Reader, u32)>,
    current: &[CurrentRun<'_>],
    deadline: Instant,
) -> fastgate_diag::Result<Vec<Target>> {
    let mut remaining = CASE_ROWS;
    for target in targets.values_mut() {
        if Instant::now() >= deadline {
            return Err(limit("insight timing scan reached its deadline"));
        }
        target.cases = case_history(target, store, current, &mut remaining)?;
    }
    Ok(targets.into_values().collect())
}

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
    query(
        reader,
        &format!(
            "SELECT t.target, r.id,
             CASE WHEN (SELECT COUNT(*) FROM target_run WHERE run_id = r.id) = 1
                 THEN r.width ELSE NULL END,
             t.wall_ns, t.log, t.tool, t.status = 'passed', r.filter IS NULL AND r.over_full = 0
             FROM run r JOIN target_run t ON r.id = t.run_id
             WHERE r.project = ?1 AND r.width > 0
             AND t.status IN ('passed', 'failed') AND t.wall_ns > 0 {completion}
             ORDER BY r.started_ms DESC, r.id DESC LIMIT ?2"
        ),
        &[project, TARGET_ROWS],
        |row| {
            Ok(Observation {
                target: row.get(0)?,
                width: row.get(2)?,
                run: Run {
                    id: row.get(1)?,
                    wall_ms: millis(row.get(3)?),
                    log: row.get(4)?,
                    tool: row.get(5)?,
                },
                full_pass: row.get::<_, bool>(6)? && row.get::<_, bool>(7)?,
            })
        },
    )
}

struct Observation {
    target: String,
    width: Option<u32>,
    run: Run,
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
                || !matches!(target.status.as_str(), "passed" | "failed")
            {
                continue;
            }
            observations.push(Observation {
                target: target.target.clone(),
                width,
                run: Run {
                    id: run.id.to_owned(),
                    wall_ms: duration_ms(target.wall),
                    log: target.log.clone(),
                    tool: target.tool.clone(),
                },
                full_pass: target.status == "passed" && !run.filtered && !run.over_full,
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

fn case_history(
    target: &Target,
    store: Option<(&Reader, u32)>,
    current: &[CurrentRun<'_>],
    remaining: &mut usize,
) -> fastgate_diag::Result<Vec<Case>> {
    let mut groups = BTreeMap::<String, Case>::new();
    for (index, run) in target.runs.iter().enumerate() {
        let observations = observations_for(run, &target.name, store, current, *remaining)?;
        *remaining = remaining.saturating_sub(observations.len());
        let mut seen = BTreeSet::new();
        for (key, name, millis) in observations {
            if !seen.insert(key.clone()) {
                continue;
            }
            if index == 0 {
                groups.insert(
                    key,
                    Case {
                        name,
                        millis: vec![millis],
                    },
                );
            } else if let Some(case) = groups.get_mut(&key) {
                case.millis.push(millis);
            }
        }
    }
    Ok(groups.into_values().collect())
}

fn observations_for(
    run: &Run,
    target: &str,
    store: Option<(&Reader, u32)>,
    current: &[CurrentRun<'_>],
    remaining: usize,
) -> fastgate_diag::Result<Vec<(String, String, u64)>> {
    if let Some(row) = current.iter().find(|row| row.id == run.id) {
        return current_cases(row, target, remaining);
    }
    match store {
        Some((reader, schema)) => cases_for_run(reader, &run.id, target, schema, remaining),
        None => Ok(Vec::new()),
    }
}

fn current_cases(
    run: &CurrentRun<'_>,
    target: &str,
    remaining: usize,
) -> fastgate_diag::Result<Vec<(String, String, u64)>> {
    if run.cases.len() > CASE_ROWS {
        return Err(limit("current work exceeded the insight case row limit"));
    }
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
        .take(remaining.saturating_add(1))
        .collect();
    if rows.len() > remaining {
        return Err(limit("insight timing scan reached its case row limit"));
    }
    Ok(rows)
}

fn cases_for_run(
    reader: &Reader,
    id: &str,
    target: &str,
    schema: u32,
    remaining: usize,
) -> fastgate_diag::Result<Vec<(String, String, u64)>> {
    let rows = query(
        reader,
        &case_sql(schema),
        &[id, target, &remaining.saturating_add(1).to_string()],
        |row| Ok((row.get(0)?, row.get(1)?, millis(row.get(2)?))),
    )?;
    if rows.len() > remaining {
        return Err(limit("insight timing scan reached its case row limit"));
    }
    Ok(rows)
}

fn case_sql(schema: u32) -> String {
    let from = |table: &str, key: &str| {
        format!(
            "SELECT {key} AS key, case_id, duration_ns FROM {table} WHERE run_id = ?1 AND target = ?2
             AND whole = 0 AND attempt = 1 AND status = 'passed' AND duration_ns >= 0"
        )
    };
    let legacy = from("case_run", "case_id");
    let source = if schema >= 3 {
        format!("{} UNION ALL {legacy}", from("keyed_case_run", "case_key"))
    } else {
        legacy
    };
    format!("{source} LIMIT ?3")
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
