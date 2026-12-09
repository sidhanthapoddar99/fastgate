//! Keeping a finished run in the home's store.

use fastgate_analytics::timings::{CaseRow, Completion, KEEP_RUNS, RunRow, TargetRow};
use fastgate_run::session::{PartReport, Report, Stopped, TargetCompletion, TargetReport};
use fastgate_store::{Home, ProjectId};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "linux")]
pub(crate) fn omission_warnings(
    doc: &serde_json::Value,
    limit: &str,
) -> Vec<fastgate_diag::Diagnostic> {
    doc["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["name"].as_str())
        .map(|target| {
            fastgate_diag::Diagnostic::warning(
                &fastgate_diag::codes::home::TIMINGS_OMITTED,
                format!("timing history for target `{target}` exceeded the {limit}"),
            )
        })
        .collect()
}

pub(crate) struct Details<'a> {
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

/// The timing data carried through the private worker packet until the coordinator settles it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Timing {
    pub commit: Option<String>,
    pub started: SystemTime,
    pub width: u32,
    pub load_max: Option<f64>,
    pub over_full: bool,
    pub filter: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Pending {
    pub id: String,
    pub timing: Timing,
    pub targets: Vec<TargetRow>,
    pub cases: Vec<CaseRow>,
    // Added only by the coordinator after it verifies the leaf's receipt.
    #[serde(skip)]
    pub memory: Option<fastgate_analytics::insights::MemorySample>,
}

#[derive(Debug)]
pub(crate) struct History {
    pub home: Home,
    pub project: ProjectId,
    pub root: std::path::PathBuf,
    pub rows: Vec<Pending>,
}

pub(crate) fn defer(
    live: Option<&crate::frame::events::Live>,
    home: &Home,
    project: &ProjectId,
    root: &Path,
    rows: Vec<Pending>,
) {
    if !rows.is_empty()
        && let Some(live) = live
    {
        live.keep_timings(History {
            home: home.clone(),
            project: project.clone(),
            root: root.to_owned(),
            rows,
        });
    }
}

impl History {
    pub(crate) fn settle(self, exit: u8) {
        if exit == 130 {
            return;
        }
        for mut row in self.rows {
            if exit >= 3 {
                row.targets.retain(|target| target.status != "passed");
                row.cases.retain(|case| {
                    row.targets
                        .iter()
                        .any(|target| target.target == case.target)
                });
            }
            if !row.targets.is_empty()
                && let Err(fault) = row.save(&self.home, &self.project, &self.root)
            {
                crate::frame::emit::write_diagnostic(&fastgate_diag::Diagnostic {
                    severity: fastgate_diag::Severity::Warning,
                    ..*fault
                });
            }
        }
    }
}

impl Pending {
    pub(crate) fn from_report(
        id: &str,
        commit: Option<&str>,
        started: SystemTime,
        report: &Report,
    ) -> Self {
        Self {
            id: id.into(),
            timing: Timing {
                commit: commit.map(str::to_owned),
                started,
                width: report.width,
                load_max: report.seen.load_max,
                over_full: report.seen.over_full,
                filter: report.filter.clone(),
            },
            targets: report
                .targets
                .iter()
                .filter(|target| target.reused.is_none())
                .map(|target| target_row(target, report.stopped.as_ref()))
                .collect(),
            cases: case_rows(report),
            memory: None,
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn matches(&self, doc: &serde_json::Value) -> bool {
        doc["run_id"] == self.id
            && doc["targets"].as_array().is_some_and(|targets| {
                targets
                    .iter()
                    .filter(|target| !target["reused"]["origin"].is_string())
                    .map(|reported| (reported["name"].as_str(), reported["status"].as_str()))
                    .eq(self
                        .targets
                        .iter()
                        .map(|row| (Some(row.target.as_str()), Some(row.status.as_str()))))
            })
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn matches_subset(&self, doc: &serde_json::Value) -> bool {
        doc["run_id"] == self.id
            && doc["targets"].as_array().is_some_and(|reported| {
                let mut seen = std::collections::BTreeSet::new();
                self.targets.iter().all(|row| {
                    seen.insert(&row.target)
                        && reported.iter().any(|target| {
                            target["name"] == row.target && target["status"] == row.status
                        })
                })
            })
    }

    fn save(self, home: &Home, project: &ProjectId, root: &Path) -> fastgate_diag::Result<()> {
        let Timing {
            commit,
            started,
            width,
            load_max,
            over_full,
            filter,
        } = self.timing;
        let details = Details {
            root,
            id: &self.id,
            commit,
            started,
            width,
            load_max,
            over_full,
            filter,
        };
        save(home, project, details, &self.targets, &self.cases)
    }
}

pub(crate) fn save(
    home: &Home,
    project: &ProjectId,
    run: Details<'_>,
    targets: &[TargetRow],
    cases: &[CaseRow],
) -> fastgate_diag::Result<()> {
    let started_ms =
        epoch_ms(run.started).ok_or_else(|| fastgate_analytics::timings::no_start_time(run.id))?;
    let run = RunRow {
        id: run.id.to_owned(),
        project: project.as_str().to_owned(),
        started_ms,
        commit: run.commit,
        worktree: path_text(&super::canonical_worktree(run.root)?),
        width: run.width,
        load_max: run.load_max,
        over_full: run.over_full,
        fastgate: crate::version::shown().to_owned(),
        filter: run.filter,
    };
    let mut store = fastgate_analytics::Store::open(home)?;
    fastgate_analytics::timings::record(&mut store, &run, targets, cases, KEEP_RUNS)
}

/// `at` in milliseconds since 1970, or `None` for a time not after 1970 or past what the store
/// holds, because the store orders history by it.
fn epoch_ms(at: SystemTime) -> Option<i64> {
    at.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_millis()).ok())
        .filter(|ms| *ms > 0)
}

pub(crate) fn case_rows(report: &Report) -> Vec<CaseRow> {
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
fn attempts(target: &str, c: &fastgate_run::verdict::Judged) -> Vec<CaseRow> {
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
    let mut final_row = row(rows.len() + 1, status_name(c.status), c.result.duration);
    final_row.cpu = c.result.cpu;
    final_row.peak_bytes = c.result.peak_bytes;
    rows.push(final_row);
    rows
}

fn status_name(s: fastgate_run::CaseStatus) -> &'static str {
    use fastgate_run::CaseStatus as S;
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
    use fastgate_run::verdict::Judged;
    use fastgate_run::{CaseId, CaseResult, CaseStatus, Reported};
    use fastgate_store::{Located, Source};
    use std::time::Duration;

    fn home(dir: &Path) -> Home {
        let located = Located {
            path: dir.join("home"),
            source: Source::Variable,
        };
        Home::open(&located).expect("home")
    }

    fn save_run(home: &Home, id: &str, started: SystemTime) -> fastgate_diag::Result<()> {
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
        let Some(reader) = fastgate_analytics::timings::open_reader(home).expect("reader") else {
            return Vec::new();
        };
        fastgate_analytics::timings::recent_runs(&reader, 10)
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
