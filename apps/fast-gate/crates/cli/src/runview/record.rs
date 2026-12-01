//! Keeping a finished run in the home's store.

use fast_gate_home::{Home, ProjectId};
use fast_gate_run::session::{PartReport, Report, Stopped, TargetCompletion, TargetReport};
use fast_gate_timings::{CaseRow, Completion, KEEP_RUNS, RunRow, TargetRow};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Keeps the run's times in the home's store.
pub fn record(
    home: &Home,
    project: &ProjectId,
    (root, commit): (&Path, Option<String>),
    (run_id, started): (&str, SystemTime),
    report: &Report,
) -> fast_gate_diag::Result<()> {
    let targets: Vec<_> = report
        .targets
        .iter()
        .map(|t| target_row(t, report.stopped.as_ref()))
        .collect();
    let cases = case_rows(report);
    save(
        home,
        project,
        Details {
            root,
            commit,
            id: run_id,
            started,
            width: report.width,
            load_max: report.seen.load_max,
            over_full: report.seen.over_full,
            filter: report.filter.clone(),
        },
        &targets,
        &cases,
    )
}

pub struct Details<'a> {
    pub root: &'a Path,
    pub commit: Option<String>,
    pub id: &'a str,
    /// When the run started. Never read from the ID: a queue run's ID is not a decimal time.
    pub started: SystemTime,
    pub width: u32,
    pub load_max: Option<f64>,
    pub over_full: bool,
    pub filter: Option<String>,
}

pub fn save(
    home: &Home,
    project: &ProjectId,
    run: Details<'_>,
    targets: &[TargetRow],
    cases: &[CaseRow],
) -> fast_gate_diag::Result<()> {
    let started_ms =
        epoch_ms(run.started).ok_or_else(|| fast_gate_timings::no_start_time(run.id))?;
    let run = RunRow {
        id: run.id.to_owned(),
        project: project.as_str().to_owned(),
        started_ms,
        commit: run.commit,
        worktree: path_text(&super::canonical_worktree(run.root)?),
        width: run.width,
        load_max: run.load_max,
        over_full: run.over_full,
        fast_gate: env!("CARGO_PKG_VERSION").to_owned(),
        filter: run.filter,
    };
    let mut store = fast_gate_home::Store::open(home)?;
    fast_gate_timings::record(&mut store, &run, targets, cases, KEEP_RUNS)
}

/// `at` in milliseconds since 1970, or `None` for a time not after 1970 or past what the store
/// holds, because the store orders history by it.
fn epoch_ms(at: SystemTime) -> Option<i64> {
    at.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_millis()).ok())
        .filter(|ms| *ms > 0)
}

pub fn case_rows(report: &Report) -> Vec<CaseRow> {
    report
        .targets
        .iter()
        .flat_map(|t| t.cases.iter().flat_map(|c| attempts(&t.name, c)))
        .collect()
}

fn target_row(t: &TargetReport, stopped: Option<&Stopped>) -> TargetRow {
    TargetRow {
        target: t.name.clone(),
        status: t.status.name().to_owned(),
        completion: if t
            .parts
            .iter()
            .any(|p| matches!(p, PartReport::NotRun { .. }))
            || stopped.is_some_and(|stop| {
                stop.target == t.name && stop.target_completion == TargetCompletion::Stopped
            }) {
            Completion::Stopped
        } else {
            Completion::Complete
        },
        wall: t.wall,
        tool: t.tool.clone(),
        peak_bytes: t.peak_bytes,
        peak_scope: Some(t.peak_scope.to_owned()),
        log: Some(path_text(&t.log)),
    }
}

/// One row per attempt of a case: each earlier one failed, the last has the case's own status.
fn attempts(target: &str, c: &fast_gate_run::verdict::Judged) -> Vec<CaseRow> {
    let Some(case_key) = &c.case_key else {
        return Vec::new();
    };
    let row = |attempt: usize, status: &str, duration| CaseRow {
        target: target.to_owned(),
        case_key: case_key.clone(),
        case_id: c.result.id.0.clone(),
        whole: c.result.whole,
        attempt: u32::try_from(attempt).unwrap_or(u32::MAX),
        status: status.to_owned(),
        duration,
        cpu: None,
        peak_bytes: None,
    };
    let mut rows: Vec<CaseRow> = c
        .result
        .earlier
        .iter()
        .enumerate()
        .map(|(i, d)| row(i + 1, "failed", *d))
        .collect();
    rows.push(row(
        rows.len() + 1,
        status_name(c.status),
        c.result.duration,
    ));
    rows
}

fn status_name(s: fast_gate_run::CaseStatus) -> &'static str {
    use fast_gate_run::CaseStatus as S;
    match s {
        S::Passed => "passed",
        S::Failed => "failed",
        S::NotRun => "not_run",
        S::Unjudged => "unjudged",
    }
}

fn path_text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_home::{Located, Source};
    use fast_gate_run::verdict::Judged;
    use fast_gate_run::{CaseId, CaseResult, CaseStatus, Reported};
    use std::time::Duration;

    fn home(dir: &Path) -> Home {
        let located = Located {
            path: dir.join("home"),
            source: Source::Variable,
        };
        Home::open(&located).expect("home")
    }

    fn save_run(home: &Home, id: &str, started: SystemTime) -> fast_gate_diag::Result<()> {
        let target = TargetRow {
            target: "unit".into(),
            status: "passed".into(),
            completion: Completion::Complete,
            wall: Duration::from_secs(1),
            tool: None,
            peak_bytes: None,
            peak_scope: None,
            log: None,
        };
        let run = Details {
            root: home.root(),
            commit: None,
            id,
            started,
            width: 1,
            load_max: None,
            over_full: false,
            filter: None,
        };
        let project = ProjectId::explicit("history").expect("project");
        save(home, &project, run, &[target], &[])
    }

    fn kept(home: &Home) -> Vec<(String, i64)> {
        let Some(reader) = fast_gate_timings::open_reader(home).expect("reader") else {
            return Vec::new();
        };
        fast_gate_timings::recent_runs(&reader, 10)
            .expect("runs")
            .into_iter()
            .map(|run| (run.id, run.started_ms))
            .collect()
    }

    #[test]
    fn a_queue_runs_hex_id_keeps_the_runs_own_start_and_sorts_as_the_newest() {
        let dir = tempfile::tempdir().expect("temp");
        let home = home(dir.path());
        let at = |ms| UNIX_EPOCH + Duration::from_millis(ms);
        // A queue run's ID starts with the time in hex, which once parsed as no number and kept 0.
        save_run(&home, "1796099584951-878861", at(1_796_099_584_951)).expect("older run");
        save_run(&home, "1a22fe16aa0-e4fdb-1", at(1_796_099_628_736)).expect("queue run");
        assert_eq!(
            kept(&home),
            [
                ("1a22fe16aa0-e4fdb-1".to_owned(), 1_796_099_628_736),
                ("1796099584951-878861".to_owned(), 1_796_099_584_951),
            ]
        );
    }

    #[test]
    fn a_run_with_no_start_after_1970_is_refused_and_not_kept() {
        let dir = tempfile::tempdir().expect("temp");
        let home = home(dir.path());
        let error = save_run(&home, "1a22fe16aa0-e4fdb-1", UNIX_EPOCH).expect_err("refused");
        assert_eq!(error.code.id, "FG5012");
        assert!(error.cause.contains("no start time"), "{}", error.cause);
        assert_eq!(kept(&home), []);
    }

    #[test]
    fn each_attempt_of_a_retried_case_is_a_row_of_its_own() {
        let mut result = CaseResult::new(CaseId("s x".into()), Reported::Passed, None);
        result.earlier = vec![Some(Duration::from_millis(5)), None];
        let c = Judged {
            case_key: Some("opaque".into()),
            result,
            status: CaseStatus::Passed,
            why: None,
        };
        let rows: Vec<(u32, String)> = attempts("t", &c)
            .into_iter()
            .map(|r| (r.attempt, r.status))
            .collect();
        assert_eq!(
            rows,
            [
                (1, "failed".into()),
                (2, "failed".into()),
                (3, "passed".into())
            ]
        );
    }
}
