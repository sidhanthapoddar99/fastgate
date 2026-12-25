//! What a pass must prove before it is kept: every case passed or was skipped, and none was tried
//! again. A JUnit report that says nothing of retries is kept, as a command with no report at all
//! is kept by its exit code; one that shows a retry never is.

use super::Run;
use crate::session::TargetReport;
use crate::{CaseResult, Reported};
use fastgate_cache::{
    input::{InputKind, InputStamp, declared_input},
    ordinary::{CaseNames, Cases, PassCounts, VerdictPass},
};
use fastgate_workspace::config::RunKind;
use std::num::NonZeroUsize;

/// What the report of a target proves.
pub(super) struct Proved {
    pub(super) pass: VerdictPass,
    /// The report file that proves it, when the target's command writes one.
    pub(super) report: Option<InputStamp>,
    /// The cases of a test target.
    pub(super) names: CaseNames,
}

impl Run<'_> {
    /// The pass that a target's report proves. The judged cases are the proof, but for a command
    /// that writes a report.
    pub(super) fn proved_pass(&self, target: &TargetReport) -> Option<Proved> {
        let run = self.loaded.config.runs.get(&target.name)?;
        if self.checked.contains_key(&target.name) {
            return Some(Proved {
                pass: self.checked_pass(target)?,
                report: None,
                names: CaseNames::default(),
            });
        }
        if matches!(run.kind, RunKind::Command { junit: true, .. }) {
            return self.reported_pass(target);
        }
        // A JUnit report has no field of its own for a retry; every other runner counts them.
        let once = match &run.kind {
            RunKind::PerFile(per_file) if per_file.junit => CaseResult::shows_no_retry,
            _ => CaseResult::retry_free,
        };
        let (counts, passed) = judged_pass(target, once)?;
        Some(Proved {
            pass: VerdictPass::new(self.run_id, counts, self.passed_cases(&passed)),
            report: None,
            names: CaseNames {
                passed,
                skipped: target.skipped_cases.iter().map(|id| id.0.clone()).collect(),
            },
        })
    }

    /// What a pass says of the cases `passed`, whose results are all that proves it.
    pub(super) fn passed_cases(&self, passed: &[String]) -> Cases {
        let rows: Vec<_> = passed.iter().map(|id| row(Reported::Passed, id)).collect();
        self.store.verdict_cases(rows.iter().map(String::as_str))
    }

    fn reported_pass(&self, target: &TargetReport) -> Option<Proved> {
        let counts = pass_counts(target, CaseResult::shows_no_retry)?;
        // The target's folder lies beside its log, which for a part is below its parent's folder.
        let folder = target.log.parent()?.join(&target.name);
        if !folder.starts_with(self.dir.path()) {
            return None;
        }
        let folder = fastgate_base::fs::claimed::Claimed::open_private(&folder).ok()?;
        let path = folder.path().join("report.json");
        let stamp =
            declared_input(&self.loaded.root, path.clone(), InputKind::NativeContent).ok()?;
        let bytes = folder.read_bounded("report.json", 16 << 20).ok()??;
        let rows: Vec<ReportRow> = serde_json::from_slice(&bytes).ok()?;
        if rows
            .iter()
            .filter(|row| row.reported == Reported::Passed)
            .count()
            != counts.passed.get()
            || rows.len().checked_sub(counts.passed.get())? != counts.skipped
            || rows.iter().any(|row| !row.shows_no_retry())
            || stamp != declared_input(&self.loaded.root, path, InputKind::NativeContent).ok()?
        {
            return None;
        }
        let all: Vec<_> = rows.iter().map(|r| row(r.reported, &r.id.0)).collect();
        let cases = self.store.verdict_cases(all.iter().map(String::as_str));
        let (passed, skipped) = rows
            .into_iter()
            .partition::<Vec<_>, _>(|row| row.reported == Reported::Passed);
        let names = |rows: Vec<ReportRow>| rows.into_iter().map(|row| row.id.0).collect();
        Some(Proved {
            pass: VerdictPass::new(self.run_id, counts, cases),
            report: Some(stamp),
            names: CaseNames {
                passed: names(passed),
                skipped: names(skipped),
            },
        })
    }
}

/// How a pass counts one case.
fn row(reported: Reported, id: &str) -> String {
    format!("{reported:?}:{id}")
}

#[derive(serde::Deserialize)]
struct ReportRow {
    id: crate::CaseId,
    reported: Reported,
    retries: Option<usize>,
    #[serde(default)]
    retry_count_unknown: bool,
}

impl ReportRow {
    fn shows_no_retry(&self) -> bool {
        !self.id.0.is_empty()
            && !self.retry_count_unknown
            && matches!(self.reported, Reported::Passed | Reported::Skipped)
            && self.retries.unwrap_or(0) == 0
    }
}

/// The counts of a complete pass judged from the target's own cases, and the names of those that
/// passed: every case passed or skipped, and each ran `once`.
pub(super) fn judged_pass(
    target: &TargetReport,
    once: fn(&CaseResult) -> bool,
) -> Option<(PassCounts, Vec<String>)> {
    if target.status != crate::verdict::TargetStatus::Passed || target.reused.is_some() {
        return None;
    }
    let counts = pass_counts(target, once)?;
    let passed = target.cases.iter().map(|row| row.result.id.0.clone());
    Some((counts, passed.collect()))
}

/// The counts of a target whose every case passed, each `once` by what its runner said of it.
fn pass_counts(target: &TargetReport, once: fn(&CaseResult) -> bool) -> Option<PassCounts> {
    let passed = |row: &crate::verdict::Judged| {
        let result = &row.result;
        !result.id.0.is_empty() && result.reported == Reported::Passed && once(result)
    };
    if target.exit() != 0 || !target.parts.is_empty() || !target.cases.iter().all(passed) {
        return None;
    }
    Some(PassCounts {
        passed: NonZeroUsize::new(target.cases.len())?,
        skipped: target.skipped,
    })
}

/// Checks whether a target that used another target's build (`shared`) may store its pass: its
/// inputs when its worker started must match the coordinator's starting snapshot, and the
/// builder's compiler must match the worker's compiler. Returns `None` when allowed, or
/// `Some((note, change))` where `change` names what moved while the run was going (`None` when no
/// starting snapshot was given).
pub(super) fn shared_build_check(
    shared: &crate::contract::SharedBuild,
    before: &super::Snapshot,
    coordinator_snapshot: Option<&str>,
) -> Option<(&'static str, Option<super::SharedChange>)> {
    use super::SharedChange;
    let Some(expected) = coordinator_snapshot else {
        return Some((
            "the target used another target's build without a starting snapshot, so its pass was not stored",
            None,
        ));
    };
    let compiler_changed = before
        .compiler()
        .is_some_and(|expected_compiler| shared.compiler.as_deref() != Some(expected_compiler));
    // The borrowed build ran between the two looks, so the folders' stamps count: a file made
    // and removed in that time shows only there, and the build may have read it.
    let expected: Vec<&str> = expected.split(':').collect();
    let (same_files, same_toolchain, same_folders) = match expected[..] {
        [inputs, toolchain, strict] => (
            before.key().split(':').next() == Some(inputs),
            before.toolchain_digest() == toolchain,
            before.strict_inputs_digest() == strict,
        ),
        // Old or damaged text says nothing of any file.
        _ => (false, true, false),
    };
    let toolchain_changed = !same_toolchain || compiler_changed;
    match (!same_files || !same_folders, toolchain_changed) {
        (false, false) => None,
        // The strict part adds only the folders' stamps to the files.
        (true, false) if same_files => Some((
            "a name was made or removed in a folder it reads while the run was going and it used another target's build, so its pass was not stored",
            Some(SharedChange::Folders),
        )),
        (true, false) => Some((
            "its files changed while the run was going and it used another target's build, so its pass was not stored",
            Some(SharedChange::Files),
        )),
        (false, true) => Some((
            "the compiler changed while the run was going and it used another target's build, so its pass was not stored",
            Some(SharedChange::Compiler),
        )),
        (true, true) => Some((
            "its files and compiler changed while the run was going and it used another target's build, so its pass was not stored",
            Some(SharedChange::Both),
        )),
    }
}

/// Whether a Rust target's binaries were built another way than its key says: the key holds the
/// group the run planned, but a target whose group build failed elsewhere builds alone, with its
/// own feature set, so its pass would answer for binaries the key does not describe.
pub(super) fn built_other_than_keyed(
    run: Option<&fastgate_workspace::config::Run>,
    built: Option<&'static str>,
) -> bool {
    let Some(RunKind::Rust(rust)) = run.map(|run| &run.kind) else {
        return false;
    };
    match &rust.build.group {
        None => false,
        // Either build may be made, and each has its own key.
        Some(group) if group.either() => !matches!(built, Some("group" | "whole" | "alone")),
        Some(_) => built != Some("group"),
    }
}
