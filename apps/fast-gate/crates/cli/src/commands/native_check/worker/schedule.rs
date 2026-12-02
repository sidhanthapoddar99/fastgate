//! Dispatch one checker at a time while keeping the report in selection order.

use super::super::cache::SlowLookup;
use fast_gate_diag::Diagnostic;
use fast_gate_home::{Home, ProjectId, Store};
use fast_gate_lint::{Ctx, Job, UnitResult};
use std::cmp::Reverse;
use std::time::Duration;

pub(super) fn run(
    jobs: &[Job<'_>],
    ctx: Ctx<'_>,
    home: &Home,
    project: &ProjectId,
    worktree: &str,
    cache: &mut super::super::cache::Cache<'_>,
) -> (Vec<UnitResult>, Vec<String>, Vec<Diagnostic>) {
    let mut warnings = Vec::new();
    let history = estimates(home, project.as_str(), worktree, jobs).unwrap_or_else(|why| {
        warnings.push(
            Diagnostic::warning(why.code, why.cause)
                .note("native units will run in selection order"),
        );
        Vec::new()
    });
    let history: Vec<_> = if history.is_empty() {
        jobs.iter().map(|_| Estimate::default()).collect()
    } else {
        history
    };
    let mut outcomes = vec![None; jobs.len()];
    let mut timings = Vec::new();
    let p95: Vec<_> = history.iter().map(|unit| unit.p95).collect();
    for index in order(&p95) {
        let (result, fresh) = cache.run(&jobs[index], ctx, history[index].slower.as_ref());
        if fresh
            && let Some(unit) = &result
            && unit.status() != fast_gate_lint::Status::NotRun
        {
            timings.push((jobs[index].unit.name.as_str(), unit.millis));
        }
        outcomes[index] = result;
    }
    if !timings.is_empty()
        && let Err(why) = record(home, project.as_str(), timings)
    {
        warnings.push(
            Diagnostic::warning(why.code, why.cause).note("native unit timings were not saved"),
        );
    }
    let mut results = Vec::new();
    let mut skipped = Vec::new();
    for (job, result) in jobs.iter().zip(outcomes) {
        match result {
            Some(result) => results.push(result),
            None => skipped.push(job.unit.name.clone()),
        }
    }
    (results, skipped, warnings)
}

#[derive(Default)]
struct Estimate {
    p95: Option<Duration>,
    slower: Option<SlowLookup>,
}

fn estimates(
    home: &Home,
    project: &str,
    worktree: &str,
    jobs: &[Job<'_>],
) -> fast_gate_diag::Result<Vec<Estimate>> {
    let Some(reader) = fast_gate_timings::open_reader(home)? else {
        return Ok(Vec::new());
    };
    jobs.iter()
        .map(|job| estimate(&reader, project, worktree, &job.unit.name))
        .collect()
}

fn estimate(
    reader: &fast_gate_home::Reader,
    project: &str,
    worktree: &str,
    unit: &str,
) -> fast_gate_diag::Result<Estimate> {
    let Some(times) = fast_gate_timings::native_times(reader, project, unit)? else {
        return Ok(Estimate::default());
    };
    let slower = fast_gate_timings::native_lookup(reader, project, unit, worktree)?
        .filter(|&lookup| lookup > times.median)
        .map(|lookup| SlowLookup {
            lookup,
            fresh: times.median,
        });
    Ok(Estimate {
        p95: Some(times.p95),
        slower,
    })
}

fn record(home: &Home, project: &str, timings: Vec<(&str, u64)>) -> fast_gate_diag::Result<()> {
    fast_gate_timings::record_native(&mut Store::open(home)?, project, timings)
}

fn order(history: &[Option<Duration>]) -> Vec<usize> {
    let mut measured: Vec<_> = history
        .iter()
        .enumerate()
        .filter_map(|(index, duration)| duration.map(|duration| (Reverse(duration), index)))
        .collect();
    measured.sort_unstable();
    let mut measured = measured.into_iter().map(|(_, index)| index);
    history
        .iter()
        .enumerate()
        .map(|(index, duration)| {
            if duration.is_some() {
                measured.next().expect("one entry per measured unit")
            } else {
                index
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_measured_units_longest_first_and_keeps_unknown_slots_and_ties() {
        let ms = |value| Some(Duration::from_millis(value));
        assert_eq!(order(&[None, None, None]), [0, 1, 2]);
        assert_eq!(
            order(&[ms(1), None, ms(4), ms(4), None, ms(2)]),
            [2, 1, 3, 5, 4, 0]
        );
    }
}
