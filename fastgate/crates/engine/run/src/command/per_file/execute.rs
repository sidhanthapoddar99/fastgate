//! A file's command and JUnit report, judged before it can contribute one file result.

use super::{argv, argv_with_report};
use crate::case::{CaseId, CaseResult, Reported};
use crate::command::{REPORT, capture_whole, how, read_report};
use crate::contract::{Listing, Report, RunEnd};
use crate::database::{Copy, TargetDatabase, on_copy};
use crate::folder::Producer;
use crate::judge::evidence::Evidence;
use crate::process::{Launcher, On, clock};
use crate::verdict::{self, TargetStatus};
use fastgate_base::env::JUNIT_ENV;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_base::process::ending::crash;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::Retire;
use fastgate_exec::process::writes::Usage;
use fastgate_exec::scratch::Scratch;
use fastgate_workspace::config::PerFile;
use std::path::Path;
use std::time::{Duration, Instant};

pub(crate) struct Launch<'a> {
    pub root: &'a Path,
    pub settings: &'a PerFile,
    pub file: &'a str,
    pub folder: Folder,
    pub scratch: &'a Scratch,
    pub launcher: Launcher,
    /// On the target's [`clock`].
    pub deadline: Instant,
    pub case_cap: Duration,
    /// The target's test database, whose fresh copy this file's launch gets alone.
    pub database: Option<&'a TargetDatabase<'a>>,
    pub cases: Option<&'a crate::session::resources::Cases<'a>>,
}

pub(crate) struct Completed {
    pub retired: bool,
    pub row: Option<CaseResult>,
    pub faults: Vec<Diagnostic>,
    pub peak: Option<u64>,
    pub writes: Result<Usage, &'static str>,
}

impl Completed {
    pub(crate) fn stopped(fault: Diagnostic) -> Self {
        Self {
            retired: true,
            row: None,
            faults: vec![fault],
            peak: None,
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
    pub(crate) fn execute(mut self) -> Completed {
        let _runs = clock::running();
        let mut instance = match self
            .cases
            .map(|c| c.open(self.file, &self.launcher, clock::real(self.deadline)))
            .transpose()
        {
            Ok(copy) => copy,
            Err(why) => return Completed::stopped(*why),
        };
        if let Some(copy) = &mut instance {
            self.launcher = copy.bind(self.launcher);
        }
        self.launcher.note(&format!("file {}", self.file));
        self.launcher.runs_whole(CaseId(self.file.to_owned()));
        // The copy goes once every process of the file is seen to end, before another file runs.
        let mut finished = None;
        let launch = |copy: Option<&Copy>| self.result(self.launcher.on(copy));
        let failed =
            |row: &CaseResult| matches!(row.reported, Reported::Failed | Reported::TimedOut);
        let (result, dropped) = on_copy(self.database, self.file, (launch, failed), || {
            let done = self.launcher.finish();
            let retired = done.retire == Retire::Clean;
            finished = Some(done);
            retired
        });
        let mut result = match result {
            Ok(row) => Completed {
                retired: false,
                row: Some(row),
                faults: Vec::new(),
                peak: None,
                writes: Err("a file did not finish"),
            },
            Err(fault) => Completed::stopped(*fault),
        };
        result.faults.extend(dropped);
        let finished = finished.unwrap_or_else(|| self.launcher.finish());
        result.retired = finished.retire != Retire::Unknown;
        result.peak = finished.peak_bytes;
        result.faults.extend(finished.faults);
        if let Some(row) = &mut result.row {
            row.left = finished.left;
        }
        if finished.retire != Retire::Clean {
            result.faults.push(Diagnostic::error(
                &code::INTERRUPTED,
                format!(
                    "the process tree of file {:?} did not retire cleanly",
                    self.file
                ),
            ));
        }
        if let Some(copy) = instance {
            copy.close(result.retired);
        }
        result.writes = self.launcher.writes();
        result
    }

    fn result(&self, on: On<'_>) -> fastgate_diag::Result<CaseResult> {
        let cap = self
            .case_cap
            .min(self.deadline.saturating_duration_since(clock::now()));
        if cap.is_zero() {
            return Err(
                Diagnostic::error(&code::CANNOT_START, "the file's deadline elapsed").into(),
            );
        }
        if self.settings.junit {
            self.junit(on, cap)
        } else {
            let argv = self.argv(None)?;
            let end = capture_whole(on, self.file, &argv, cap)?;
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

    fn junit(&self, on: On<'_>, cap: Duration) -> fastgate_diag::Result<CaseResult> {
        let producer = Producer::create(self.scratch, &self.launcher)?;
        let path = producer.folder.path().join(REPORT);
        let shown = path.to_string_lossy();
        let argv = self.argv(Some(&shown))?;
        let env = [(JUNIT_ENV.to_owned(), shown.to_string())];
        let ended = on.run(&argv, &env, cap, &mut |_| true)?;
        if ended.killed {
            let mut row = CaseResult::new(
                CaseId(self.file.to_owned()),
                Reported::TimedOut,
                Some(ended.wall),
            );
            row.message = Some("the command was stopped at its time cap".into());
            return Ok(row);
        }
        if crash(None, ended.signal).is_some() {
            let id = CaseId(self.file.to_owned());
            let mut row = CaseResult::new(id, Reported::Failed, Some(ended.wall));
            row.message = Some(how(&ended));
            return Ok(row);
        }
        let report = read_report(&producer, &self.folder, &self.launcher, &shown);
        junit_result(self.file, &self.launcher, report, ended.exit, ended.wall)
    }
}

fn no_junit(file: &str, end: RunEnd) -> fastgate_diag::Result<CaseResult> {
    let Report::Read(mut rows) = end.report else {
        return Err(Diagnostic::error(&code::NO_REPORT, "the command has no file result").into());
    };
    let mut row = rows.pop().expect("one whole command row");
    if end.crashed {
        let how = row.message.unwrap_or_default();
        return Err(
            Diagnostic::error(&code::EXIT_DISAGREES, format!("file {file:?}: {how}")).into(),
        );
    }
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

/// How often the file's cases were tried again, or `None` when its report does not say.
fn retry_proof(rows: &[CaseResult]) -> Option<usize> {
    if !rows.iter().all(CaseResult::shows_no_retry) {
        let counts = rows
            .iter()
            .map(|row| row.retries.unwrap_or(row.earlier.len()));
        return Some(counts.max().unwrap_or(0).max(1));
    }
    (rows.iter().any(|row| row.reported != Reported::Skipped)
        && rows.iter().all(CaseResult::retry_free))
    .then_some(0)
}
