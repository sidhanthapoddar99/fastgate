//! Dispatch the checkers, longest first, while keeping the report in selection order.

pub(super) mod lanes;

use super::retained::Retained;
use fastgate_analytics::Store;
use fastgate_base::sync::lock;
use fastgate_diag::Diagnostic;
use fastgate_diag::findings::UnitResult;
use fastgate_lint::Job;
use fastgate_store::{Home, ProjectId};
use std::cmp::Reverse;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

pub(in super::super) struct Scheduled {
    pub results: Vec<UnitResult>,
    pub skipped: Vec<String>,
    pub warnings: Vec<Diagnostic>,
    pub fresh_work: bool,
}

/// Each result is charged to `retained` before the run keeps it. `places` says where each job builds,
/// for those that may run beside another one. `check` gets a job and its lane.
pub(super) fn run(
    jobs: &[Job<'_>],
    (home, project): (&Home, &ProjectId),
    retained: &mut Retained,
    places: &[Option<PathBuf>],
    check: impl Fn(&Job<'_>, usize) -> Option<UnitResult> + Sync,
) -> Scheduled {
    let mut warnings = Vec::new();
    let history = durations(home, project.as_str(), jobs).unwrap_or_else(|why| {
        warnings.push(
            Diagnostic::warning(why.code, why.cause)
                .note("native units will run in selection order"),
        );
        vec![None; jobs.len()]
    });
    let kept = Mutex::new((retained, vec![None; jobs.len()], Vec::new(), 0));
    lanes::run(order(&history), places, |index, lane| {
        let job = &jobs[index];
        let result = check(job, lane);
        let (retained, outcomes, timings, ran) = &mut *lock(&kept);
        let result = result.map(|unit| retained.keep(unit));
        if let Some(unit) = &result
            && unit.status() != fastgate_diag::findings::Status::NotRun
        {
            *ran += 1;
            // The time of a unit that yielded says little, so it never replaces a known one.
            if lane == lanes::FIRST || history[index].is_none() {
                timings.push((job.unit.name.as_str(), unit.millis));
            }
        }
        outcomes[index] = result;
    });
    let (_, outcomes, timings, ran) = kept.into_inner().unwrap_or_else(|p| p.into_inner());
    let fresh_work = !jobs.is_empty() && ran == jobs.len();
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
    use fastgate_diag::findings::{Finding, Level};
    use fastgate_workspace::check::{Tool, Unit};

    fn unit(index: usize) -> Unit {
        Unit {
            name: format!("package-{index:02}"),
            tool: Tool::Ruff,
            root: format!("packages/{index:02}"),
            paths: vec!["src".into()],
            launcher: Vec::new(),
            executable: None,
            version: "0.17.6".into(),
            project_file: None,
            args: Vec::new(),
            clippy: Default::default(),
            incremental: false,
        }
    }

    /// A failed result for `job` with `count` findings, each within the unit's own limits.
    fn failed(job: &Job<'_>, count: usize) -> UnitResult {
        let findings = (0..count).map(|line| {
            let mut finding = Finding::new(Level::Error, "an unused import after a rule change");
            finding.file = Some(format!("{}/src/module.py", job.unit.root));
            finding.line = Some(line as u32 + 1);
            finding.rule = Some("F401".into());
            finding
        });
        let unit = UnitResult::new(&job.unit.name, job.unit.tool.name());
        fastgate_diag::findings::result::Evidence::native_failure(unit, findings.collect())
            .expect("error findings")
            .finish()
    }

    #[test]
    fn many_units_with_findings_never_keep_more_than_the_run_can_report() {
        // 50 packages with 10,000 findings each: every unit fits its own limit of 20,000, but the
        // run would keep 500,000 findings and copies of them.
        let dir = tempfile::tempdir().expect("home");
        let located = fastgate_store::Located {
            path: dir.path().join("home"),
            source: fastgate_store::Source::Variable,
        };
        let home = Home::open(&located).expect("home");
        let project = ProjectId::explicit("p").expect("project");
        let units: Vec<_> = (0..50).map(unit).collect();
        let jobs: Vec<_> = units
            .iter()
            .map(|unit| Job {
                unit,
                scope: fastgate_lint::Scope::Full,
                limit: Duration::from_secs(60),
            })
            .collect();
        let mut retained = Retained::new();
        let places = vec![None; jobs.len()];
        let scheduled = run(
            &jobs,
            (&home, &project),
            &mut retained,
            &places,
            |job, _| Some(failed(job, 10_000)),
        );
        let kept: usize = scheduled
            .results
            .iter()
            .map(|unit| unit.findings().len())
            .sum();
        assert!(kept <= 100_000, "the run kept {kept} findings");
        let full: Vec<_> = scheduled
            .results
            .iter()
            .filter(|unit| unit.problems().iter().any(|d| d.code.id == "FG9019"))
            .collect();
        assert!(!full.is_empty(), "no unit says the run's report is full");
        for unit in full {
            assert!(unit.findings().is_empty(), "{}", unit.name());
            assert_eq!(unit.status(), fastgate_diag::findings::Status::NotRun);
            let cause = &unit.problems()[0].cause;
            assert!(cause.starts_with(&format!("{}: ", unit.name())), "{cause}");
        }
    }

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
