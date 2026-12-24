//! Keeping a finished run in the home's store.

use super::costs::Costs;
use super::listed::{self, Cases};
use fastgate_analytics::commands::{self, DiskReading, Ended, Listed, Records, Waits};
use fastgate_analytics::store::{self, Store};
use fastgate_analytics::timings::{
    CaseRow, Completion, RunRow, Setup, SetupPart, TargetRow, TestTimes,
};
use fastgate_run::session::{PartReport, Report, Stopped, TargetCompletion, TargetReport};
use fastgate_store::{Home, ProjectId};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn omission_warnings(
    doc: &serde_json::Value,
    limit: &str,
) -> Vec<fastgate_diag::Diagnostic> {
    super::rows(doc, "targets")
        .filter_map(|row| row["name"].as_str())
        .map(|target| {
            fastgate_diag::Diagnostic::warning(
                &fastgate_diag::codes::home::TIMINGS_OMITTED,
                format!("timing history for target `{target}` exceeded the {limit}"),
            )
        })
        .collect()
}

/// The timing data carried through the private worker packet until the coordinator settles it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Timing {
    pub commit: Option<String>,
    /// When the run started. Never read from the ID: a queue run's ID is not a decimal time.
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
    /// Every target that ran, whatever rows its history keeps of it.
    pub listed: Vec<Cases>,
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
    /// What the config says of the project's targets, for the suggestions.
    pub configured: fastgate_analytics::insights::Configured,
}

pub(crate) fn defer(
    live: Option<&crate::frame::events::Live>,
    home: &Home,
    project: &ProjectId,
    loaded: &fastgate_workspace::config::Loaded,
    rows: Vec<Pending>,
) {
    if !rows.is_empty()
        && let Some(live) = live
    {
        live.keep_timings(History {
            home: home.clone(),
            project: project.clone(),
            root: loaded.root.clone(),
            rows,
            configured: crate::commands::insights::configured(home, loaded),
        });
    }
}

/// How long an interrupted command waits for the store, so Ctrl-C ends it soon.
const INTERRUPTED_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// How long a command with no timings to keep waits for the store. Nothing later needs its costs,
/// so a busy store may not hold its verdict back for long.
const COSTS_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Keeps what a finished command leaves, all in one transaction: its timings, its costs and the
/// disks' counters. The store only serves later commands, so one that cannot be written is a
/// warning.
pub(crate) fn settle(history: Option<History>, costs: Option<Costs>, exit: u8) {
    if let Err(fault) = keep(history, costs, exit) {
        crate::frame::emit::write_diagnostic(&fastgate_diag::Diagnostic {
            severity: fastgate_diag::Severity::Warning,
            ..*fault
        });
    }
}

fn keep(history: Option<History>, mut costs: Option<Costs>, exit: u8) -> fastgate_diag::Result<()> {
    let Some(home) = history
        .as_ref()
        .map(|history| &history.home)
        .or_else(|| costs.as_ref().map(|costs| &costs.origin.home))
        .cloned()
    else {
        return Ok(());
    };
    let own = costs.as_ref().map(|costs| costs.command.id.clone());
    let mut history = history;
    let listed = history
        .as_mut()
        .map(|history| history.listed(own.as_deref()));
    let mut listed = listed.unwrap_or_default();
    if let Some(costs) = &mut costs {
        listed.extend(costs.seen_to_end(&listed));
    }
    let runs = history.map(|history| history.kept(exit)).transpose()?;
    let runs: Vec<_> = runs.iter().flatten().map(Kept::rows).collect();
    if runs.is_empty() && listed.is_empty() && costs.is_none() {
        return Ok(());
    }
    let mut store = match exit {
        130 => Store::open_brief(&home, INTERRUPTED_WAIT)?,
        _ if runs.is_empty() => Store::open_brief(&home, COSTS_WAIT)?,
        _ => Store::open_brief(&home, store::BUSY_TIMEOUT)?,
    };
    let disks = costs
        .as_ref()
        .map(|costs| disks([home.root(), &costs.origin.root]))
        .unwrap_or_default();
    let (mut held, mut records, mut beside) = (None, Records::default(), Vec::new());
    let command = costs.map(|mut costs| {
        held = costs.held.take();
        beside = std::mem::take(&mut costs.beside);
        records = costs.records(|project, worktree, before| {
            commands::started_before(&store, (project, worktree), before).ok()
        });
        costs.settled(exit)
    });
    commands::record_ended(
        &mut store,
        Ended {
            runs: &runs,
            command: command.as_ref(),
            records: Some(&records),
            beside: &beside,
            listed: &listed,
            held: held.as_ref(),
            disks: &disks,
        },
    )
}

/// The counters of the disks behind these folders, each disk once. A disk that cannot be read is
/// left out; the view reads it again and says why.
fn disks(folders: [&Path; 2]) -> Vec<DiskReading> {
    let Ok(boot) = fastgate_exec::disk::boot() else {
        return Vec::new();
    };
    let time = |ms: u64| i64::try_from(ms).unwrap_or(i64::MAX);
    let mut found = std::collections::BTreeMap::new();
    for disk in folders
        .into_iter()
        .filter_map(|folder| fastgate_exec::disk::behind(folder).ok())
        .flatten()
    {
        let read_ms = time(fastgate_base::time::now_ms());
        found.entry(disk.id.clone()).or_insert(DiskReading {
            disk: disk.id,
            boot: boot.id.clone(),
            booted_ms: time(boot.at_ms),
            read_ms,
            counter: disk.written,
        });
    }
    found.into_values().collect()
}

/// One run's rows, ready to write.
struct Kept {
    run: RunRow,
    targets: Vec<TargetRow>,
    cases: Vec<CaseRow>,
}

impl Kept {
    fn rows(&self) -> (RunRow, &[TargetRow], &[CaseRow]) {
        (self.run.clone(), &self.targets, &self.cases)
    }
}

impl History {
    /// These rows and those of the command's last round, which speaks for each target it ran.
    pub(crate) fn then(mut self, last: Self) -> Self {
        let again = |name: &str| {
            let mut targets = last.rows.iter().flat_map(|row| &row.targets);
            targets.any(|target| target.target == name)
        };
        for row in &mut self.rows {
            row.targets.retain(|target| !again(&target.target));
            row.cases.retain(|case| !again(&case.target));
        }
        self.rows.extend(last.rows);
        self
    }

    /// The cases of every target that ran, taken out of these rows. They are kept of a stopped run
    /// too. `own` is the command that they belong to. Without one each belongs to its run.
    fn listed(&mut self, own: Option<&str>) -> Vec<Listed> {
        let ended_ms = i64::try_from(fastgate_base::time::now_ms()).unwrap_or(i64::MAX);
        let project = self.project.as_str();
        let rows = self.rows.iter_mut();
        rows.flat_map(|row| {
            let of = (project, own.unwrap_or(&row.id));
            let cases = std::mem::take(&mut row.listed).into_iter();
            let kept: Vec<_> = cases.map(|cases| cases.kept(of, ended_ms)).collect();
            kept
        })
        .collect()
    }

    /// The rows worth keeping after `exit`: none of an interrupted run, and no pass of a run that
    /// could not finish its work.
    fn kept(self, exit: u8) -> fastgate_diag::Result<Vec<Kept>> {
        if exit == 130 {
            return Ok(Vec::new());
        }
        let mut kept = Vec::new();
        for mut row in self.rows {
            if exit >= 3 {
                row.targets
                    .retain(|target| target.status != fastgate_analytics::outcome::PASSED);
                row.cases.retain(|case| {
                    row.targets
                        .iter()
                        .any(|target| target.target == case.target)
                });
            }
            if !row.targets.is_empty() {
                kept.push(row.kept(&self.project, &self.root)?);
            }
        }
        Ok(kept)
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
                filter: report.filter.as_ref().map(|f| f.shown(str::to_owned)),
            },
            targets: report
                .targets
                .iter()
                .filter(|target| target.reused.is_none() && !target.reused_a_part())
                .map(|target| target_row(target, report.stopped.as_ref()))
                .collect(),
            cases: case_rows(report),
            listed: listed::of(report),
            memory: None,
        }
    }

    pub(crate) fn matches(&self, doc: &serde_json::Value) -> bool {
        doc["run_id"] == self.id
            && doc["targets"].as_array().is_some_and(|targets| {
                targets
                    .iter()
                    .filter(|target| !reused(target))
                    .map(|reported| (reported["name"].as_str(), reported["status"].as_str()))
                    .eq(self
                        .targets
                        .iter()
                        .map(|row| (Some(row.target.as_str()), Some(row.status.as_str()))))
            })
    }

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

    fn kept(self, project: &ProjectId, root: &Path) -> fastgate_diag::Result<Kept> {
        Ok(Kept {
            run: run_row(project, root, &self.id, self.timing)?,
            targets: self.targets,
            cases: self.cases,
        })
    }
}

fn run_row(
    project: &ProjectId,
    root: &Path,
    id: &str,
    run: Timing,
) -> fastgate_diag::Result<RunRow> {
    let started_ms =
        epoch_ms(run.started).ok_or_else(|| fastgate_analytics::timings::no_start_time(id))?;
    Ok(RunRow {
        id: id.to_owned(),
        project: project.as_str().to_owned(),
        started_ms,
        commit: run.commit,
        worktree: path_text(&super::canonical_worktree(root)?),
        width: run.width,
        load_max: run.load_max,
        over_full: run.over_full,
        fastgate: crate::version::shown().to_owned(),
        filter: run.filter,
    })
}

/// `at` in milliseconds since 1970, or `None` for a time not after 1970 or past what the store
/// holds, because the store orders history by it.
pub(crate) fn epoch_ms(at: SystemTime) -> Option<i64> {
    at.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_millis()).ok())
        .filter(|ms| *ms > 0)
}

/// The cases this run timed. A case that its tool answered from a saved result has the time of an
/// earlier run, which is in the history already.
pub(crate) fn case_rows(report: &Report) -> Vec<CaseRow> {
    report
        .targets
        .iter()
        .flat_map(|t| {
            let timed = t
                .cases
                .iter()
                .filter(|c| c.result.replayed == fastgate_run::Replay::No);
            timed.flat_map(|c| attempts(&t.name, c))
        })
        .collect()
}

/// Whether the row of a target in a run's document reused a pass, or a part of it did. Its time
/// then says nothing about a fresh run.
fn reused(target: &serde_json::Value) -> bool {
    let origin = |row: &serde_json::Value| row["reused"]["origin"].is_string();
    origin(target) || (target["parts"].as_array()).is_some_and(|parts| parts.iter().any(origin))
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
        waits: Waits {
            others: t.waits.others,
            broker: t.waits.broker,
        },
        tests: test_times(&t.test_times),
        tool: t.tool.clone(),
        peak_bytes: t.peak_bytes,
        peak_scope: Some(t.peak_scope.to_owned()),
        log: Some(path_text(&t.log)),
    }
}

/// The same for the store.
fn test_times(of: &fastgate_run::running::TestTimes) -> TestTimes {
    let setup = of.setup.as_ref().map(|setup| Setup {
        setup: setup.setup,
        tests: setup.tests,
        most: setup.most.as_ref().map(|most| SetupPart {
            name: most.name.clone(),
            took: most.took,
            times: most.times,
        }),
    });
    let last = of.last.as_ref();
    TestTimes {
        last: last.map(|(id, alone)| (id.0.clone(), *alone)),
        setup,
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
        .map(|(i, d)| row(i + 1, fastgate_run::CaseStatus::Failed.name(), *d))
        .collect();
    let mut final_row = row(rows.len() + 1, c.status.name(), c.result.duration);
    final_row.cpu = c.result.cpu;
    final_row.peak_bytes = c.result.peak_bytes;
    rows.push(final_row);
    rows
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
            waits: Default::default(),
            tests: Default::default(),
            tool: None,
            peak_bytes: None,
            peak_scope: None,
            log: None,
        };
        let history = History {
            home: home.clone(),
            project: ProjectId::explicit("history").expect("project"),
            root: home.root().to_owned(),
            rows: vec![Pending {
                id: id.into(),
                timing: Timing {
                    commit: None,
                    started,
                    width: 1,
                    load_max: None,
                    over_full: false,
                    filter: None,
                },
                targets: vec![target],
                cases: Vec::new(),
                listed: Vec::new(),
                memory: None,
            }],
            configured: Default::default(),
        };
        keep(Some(history), None, 0)
    }

    fn kept(home: &Home) -> Vec<(String, i64)> {
        let Some(reader) = fastgate_analytics::timings::open_reader(home).expect("reader") else {
            return Vec::new();
        };
        fastgate_analytics::timings::recent_runs_known(&reader, 10, &mut Default::default())
            .expect("runs")
            .into_iter()
            .map(|run| (run.id, run.started_ms))
            .collect()
    }

    #[test]
    fn the_stored_case_codes_match_the_verdict_words_in_order() {
        assert_eq!(
            CaseStatus::ALL.map(CaseStatus::name),
            fastgate_analytics::timings::PACKED_CASE_STATUSES
        );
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
