//! Dispatch one checker at a time while keeping the report in selection order.

use fastgate_analytics::Store;
use fastgate_diag::Diagnostic;
use fastgate_diag::findings::UnitResult;
use fastgate_lint::Job;
use fastgate_store::{Home, ProjectId};
use std::cmp::Reverse;
use std::time::Duration;

pub(in super::super) struct Scheduled {
    pub results: Vec<UnitResult>,
    pub skipped: Vec<String>,
    pub warnings: Vec<Diagnostic>,
    pub fresh_work: bool,
}

pub(in super::super) fn run(
    jobs: &[Job<'_>],
    (home, project): (&Home, &ProjectId),
    mut check: impl FnMut(&Job<'_>) -> Option<UnitResult>,
) -> Scheduled {
    let mut warnings = Vec::new();
    let history = durations(home, project.as_str(), jobs).unwrap_or_else(|why| {
        warnings.push(
            Diagnostic::warning(why.code, why.cause)
                .note("native units will run in selection order"),
        );
        vec![None; jobs.len()]
    });
    let mut outcomes = vec![None; jobs.len()];
    let mut timings = Vec::new();
    for index in order(&history) {
        let job = &jobs[index];
        let result = check(job);
        if let Some(unit) = &result
            && unit.status() != fastgate_diag::findings::Status::NotRun
        {
            timings.push((job.unit.name.as_str(), unit.millis));
        }
        outcomes[index] = result;
    }
    let fresh_work = !jobs.is_empty() && timings.len() == jobs.len();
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
    Scheduled {
        results,
        skipped,
        warnings,
        fresh_work,
    }
}

fn durations(
    home: &Home,
    project: &str,
    jobs: &[Job<'_>],
) -> fastgate_diag::Result<Vec<Option<Duration>>> {
    let Some(reader) = fastgate_analytics::timings::open_reader(home)? else {
        return Ok(vec![None; jobs.len()]);
    };
    jobs.iter()
        .map(|job| fastgate_analytics::timings::native_p95(&reader, project, &job.unit.name))
        .collect()
}

fn record(home: &Home, project: &str, timings: Vec<(&str, u64)>) -> fastgate_diag::Result<()> {
    let mut store = Store::open_brief(home, fastgate_analytics::store::BUSY_TIMEOUT)?;
    fastgate_analytics::timings::record_native(&mut store, project, timings)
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
