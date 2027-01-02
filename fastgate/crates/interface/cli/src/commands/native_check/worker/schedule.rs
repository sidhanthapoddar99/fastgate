//! Dispatch the checkers, longest first, while keeping the report in selection order.

pub(super) mod shares;

use super::retained::Retained;
use fastgate_base::sync::lock;
use fastgate_diag::Diagnostic;
use fastgate_diag::findings::UnitResult;
use fastgate_lint::Job;
use fastgate_queue::Lease;
use fastgate_schedule::Limits;
use fastgate_store::{Home, ProjectId};
use shares::{Need, Share, Shared};
use std::cmp::Reverse;
use std::sync::Mutex;
use std::time::Duration;

pub(in super::super) struct Scheduled {
    pub results: Vec<UnitResult>,
    /// The checks without a result.
    pub skipped: Vec<String>,
    /// Those of `skipped` whose tool found none of its files among the changed ones. Any other never
    /// came to its end.
    pub untouched: Vec<String>,
    pub warnings: Vec<Diagnostic>,
}

/// Each result is charged to `retained` before the run keeps it. `needs` says what each job takes of
/// what they share. `check` gets a job and its share. `step` names the run's step that has these jobs:
/// its kept times say which of them takes the longest, so a project without any has no order but
/// the selection's.
pub(super) fn run(
    jobs: &[Job<'_>],
    (home, project, step): (&Home, &ProjectId, &str),
    retained: &mut Retained,
    (needs, shared, grow): (&[Need], Shared, Option<(&Lease, Limits)>),
    check: impl Fn(&Job<'_>, Share) -> Option<UnitResult> + Sync,
) -> Scheduled {
    let mut warnings = Vec::new();
    let history = durations(home, (project.as_str(), step), jobs).unwrap_or_else(|why| {
        warnings.push(
            Diagnostic::warning(why.code, why.cause)
                .note("native units will run in selection order"),
        );
        vec![None; jobs.len()]
    });
    let kept = Mutex::new((retained, vec![None; jobs.len()]));
    shares::run(order(&history), needs, shared, grow, |index, share| {
        let job = &jobs[index];
        let result = check(job, share);
        let (retained, outcomes) = &mut *lock(&kept);
        outcomes[index] = Some(result.map(|unit| retained.keep(unit)));
    });
    let (_, outcomes) = kept.into_inner().unwrap_or_else(|p| p.into_inner());
    let mut results = Vec::new();
    let (mut skipped, mut untouched) = (Vec::new(), Vec::new());
    for (job, outcome) in jobs.iter().zip(outcomes) {
        if let Some(Some(result)) = outcome {
            results.push(result);
            continue;
        }
        skipped.push(job.unit.name.clone());
        if outcome.is_some() {
            untouched.push(job.unit.name.clone());
        }
    }
    Scheduled {
        results,
        skipped,
        untouched,
        warnings,
    }
}

fn durations(
    home: &Home,
    of: (&str, &str),
    jobs: &[Job<'_>],
) -> fastgate_diag::Result<Vec<Option<Duration>>> {
    let Some(reader) = fastgate_analytics::timings::open_reader(home)? else {
        return Ok(vec![None; jobs.len()]);
    };
    let units = jobs.iter().map(|job| job.unit.name.as_str());
    fastgate_analytics::commands::unit_times(&reader, of, units)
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
        let need = |unit: &Unit| Need {
            takes: fastgate_lint::tools::takes(unit.tool),
            folder: None,
        };
        let needs: Vec<_> = units.iter().map(need).collect();
        let shared = Shared {
            threads: 4,
            memory: 8 << 30,
            apart: true,
            low: true,
        };
        let scheduled = run(
            &jobs,
            (&home, &project, "lint"),
            &mut retained,
            (&needs, shared, None),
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
