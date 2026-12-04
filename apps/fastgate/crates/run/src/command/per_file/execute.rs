//! A file's command and JUnit report, judged before it can contribute one file result.

use super::{argv, argv_with_report};
use crate::case::{CaseId, CaseResult, Reported};
use crate::command::{JUNIT_ENV, REPORT, capture_whole, read_report};
use crate::contract::{Listing, Report, RunEnd};
use crate::folder::{Folder, Producer, Scratch};
use crate::judge::evidence::Evidence;
use crate::process::{Launcher, Retire};
use crate::verdict::{self, TargetStatus};
use fastgate_config::PerFile;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_observe::Evidence as Observation;
use fastgate_process::process::writes::Usage;
use std::path::Path;
use std::time::{Duration, Instant};

pub(crate) struct Launch<'a> {
    pub root: &'a Path,
    pub settings: &'a PerFile,
    pub file: &'a str,
    pub folder: Folder,
    pub scratch: &'a Scratch,
    pub launcher: Launcher,
    pub deadline: Instant,
    pub case_cap: Duration,
}

pub(crate) struct Completed {
    pub row: Option<CaseResult>,
    pub faults: Vec<Diagnostic>,
    pub observation: Option<Observation>,
    pub writes: Result<Usage, &'static str>,
}

impl Completed {
    pub(crate) fn stopped(fault: Diagnostic) -> Self {
        Self {
            row: None,
            faults: vec![fault],
            observation: None,
            writes: Err("a file did not start"),
        }
    }

    /// A clean failing result can stop further file admission. A timeout may still be
    /// unjudged due to machine pressure, so the target's final judge handles it.
    pub(crate) fn verified_failure(&self) -> bool {
        self.faults.is_empty()
            && self
                .row
                .as_ref()
                .is_some_and(|row| row.reported == Reported::Failed)
    }
}

impl Launch<'_> {
    pub(crate) fn execute(self) -> Completed {
        self.launcher.note(&format!("file {}", self.file));
        let mut result = match self.result() {
            Ok(row) => Completed {
                row: Some(row),
                faults: Vec::new(),
                observation: None,
                writes: Err("a file did not finish"),
            },
            Err(fault) => Completed::stopped(*fault),
        };
        let finished = self.launcher.finish();
        result.faults.extend(finished.faults);
        if finished.retire != Retire::Clean {
            result.faults.push(Diagnostic::error(
                &code::INTERRUPTED,
                format!(
                    "the process tree of file {:?} did not retire cleanly",
                    self.file
                ),
            ));
        }
        if result.faults.is_empty()
            && result
                .row
                .as_ref()
                .is_some_and(|row| row.reported != Reported::Skipped)
        {
            result.observation = self.launcher.observation();
        }
        result.writes = self.launcher.writes();
        result
    }

    fn result(&self) -> fastgate_diag::Result<CaseResult> {
        let cap = self
            .case_cap
            .min(self.deadline.saturating_duration_since(Instant::now()));
        if cap.is_zero() {
            return Err(
                Diagnostic::error(&code::CANNOT_START, "the file's deadline elapsed").into(),
            );
        }
        if self.settings.junit {
            self.junit(cap)
        } else {
            let argv = self.argv(None)?;
            let end = capture_whole(&self.launcher, self.file, &argv, Some(cap))?;
            no_junit(self.file, end)
        }
    }

    fn argv(&self, report: Option<&str>) -> fastgate_diag::Result<Vec<String>> {
        let expanded = if report.is_some() {
            argv_with_report(self.root, self.file, self.settings, report)
        } else {
            argv(self.root, self.file, self.settings)
        };
        expanded.map_err(|why| Diagnostic::error(&code::CANNOT_START, why).into())
    }

    fn junit(&self, cap: Duration) -> fastgate_diag::Result<CaseResult> {
        let producer = Producer::create(self.scratch, &self.launcher)?;
        let traced = producer.trace_report(self.scratch, REPORT);
        let path = producer.folder.path().join(REPORT);
        let shown = path.to_string_lossy();
        let argv = self.argv(Some(&shown))?;
        let env = [(JUNIT_ENV.to_owned(), shown.to_string())];
        let ended = self.launcher.run(&argv, &env, Some(cap), &mut |_| true)?;
        if ended.killed {
            let mut row = CaseResult::new(
                CaseId(self.file.to_owned()),
                Reported::TimedOut,
                Some(ended.wall),
            );
            row.message = Some("the command was stopped at its time cap".into());
            return Ok(row);
        }
        let report = read_report(
            &producer,
            &self.folder,
            &self.launcher,
            &shown,
            traced.as_deref(),
            crate::junit::CaseNames::NumberDuplicates,
        );
        junit_result(self.file, &self.launcher, report, ended.exit, ended.wall)
    }
}

fn no_junit(file: &str, end: RunEnd) -> fastgate_diag::Result<CaseResult> {
    if end.crashed {
        return Err(Diagnostic::error(
            &code::EXIT_DISAGREES,
            format!("file {file:?}: its command was killed by a signal"),
        )
        .into());
    }
    let Report::Read(mut rows) = end.report else {
        return Err(Diagnostic::error(&code::NO_REPORT, "the command has no file result").into());
    };
    let mut row = rows.pop().expect("one whole command row");
    row.whole = false;
    row.retries = Some(0);
    Ok(row)
}

fn junit_result(
    file: &str,
    launcher: &Launcher,
    report: Report,
    exit: Option<i32>,
    elapsed: Duration,
) -> fastgate_diag::Result<CaseResult> {
    let rows = report.rows().unwrap_or_default();
    if exit == Some(0)
        && !rows.is_empty()
        && rows.iter().all(|row| row.reported == Reported::Skipped)
    {
        return Ok(CaseResult::new(
            CaseId(file.to_owned()),
            Reported::Skipped,
            Some(elapsed),
        ));
    }
    let selected = rows
        .iter()
        .filter(|row| row.reported != Reported::Skipped)
        .map(|row| row.id.clone())
        .collect();
    let retries = retry_proof(rows);
    let first = rows
        .iter()
        .find(|row| matches!(row.reported, Reported::Failed | Reported::TimedOut) || row.flaky());
    if let Some(failure) = first {
        launcher.note(&failure.log_block());
    }
    let message =
        first.map(|row| format!("{}: {}", row.id, row.message.as_deref().unwrap_or("failed")));
    let end = RunEnd {
        exit,
        killed: false,
        report,
        crashed: exit.is_none(),
        no_cases: false,
    };
    let inner = verdict::decide(&Evidence::new(file, Listing::Cases(selected), Some(end)));
    let status = match inner.status {
        TargetStatus::Passed => Reported::Passed,
        TargetStatus::Failed => Reported::Failed,
        _ => {
            return Err(inner
                .diagnostics
                .into_iter()
                .next()
                .unwrap_or_else(|| {
                    Diagnostic::error(
                        &code::NO_REPORT,
                        format!("file {file:?}: no verified JUnit result"),
                    )
                })
                .into());
        }
    };
    let mut row = CaseResult::new(CaseId(file.to_owned()), status, Some(elapsed));
    row.retries = retries;
    row.message = message;
    Ok(row)
}

fn retry_proof(rows: &[CaseResult]) -> Option<usize> {
    let mut ran = rows
        .iter()
        .filter(|row| row.reported != Reported::Skipped)
        .peekable();
    (ran.peek().is_some() && ran.all(|row| row.retries == Some(0) && !row.retried())).then_some(0)
}
