//! The masked JUnit report and the judgment must both prove a zero-retry pass.

use super::Run;
use crate::session::TargetReport;
use fastgate_cache::{
    input::{InputKind, InputStamp, declared_input},
    ordinary::{PassCounts, VerdictPass},
};
use fastgate_workspace::config::RunKind;
use std::num::NonZeroUsize;

impl Run<'_> {
    /// The pass a target's report proves, and the report file that proves it when its command
    /// writes one. Every other runner's judged cases are the proof.
    pub(super) fn proved_pass(
        &self,
        target: &TargetReport,
    ) -> Option<(VerdictPass, Option<InputStamp>)> {
        let run = self.loaded.config.runs.get(&target.name)?;
        if matches!(run.kind, RunKind::Command { junit: true, .. }) {
            let (pass, stamp) = self.reported_pass(target)?;
            return Some((pass, Some(stamp)));
        }
        let (counts, names) = judged_pass(target)?;
        let pass = VerdictPass {
            origin: self.run_id.into(),
            counts,
            cases: self.store.verdict_cases(names.iter().map(String::as_str)),
        };
        Some((pass, None))
    }

    fn reported_pass(&self, target: &TargetReport) -> Option<(VerdictPass, InputStamp)> {
        let counts = pass_counts(target)?;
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
            .filter(|row| row.reported == crate::Reported::Passed)
            .count()
            != counts.passed.get()
            || rows.len().checked_sub(counts.passed.get())? != counts.skipped
            || rows.iter().any(|row| !row.zero_retry())
            || stamp != declared_input(&self.loaded.root, path, InputKind::NativeContent).ok()?
        {
            return None;
        }
        let names: Vec<_> = rows
            .iter()
            .map(|row| format!("{:?}:{}", row.reported, row.id.0))
            .collect();
        let cases = self.store.verdict_cases(names.iter().map(String::as_str));
        Some((
            VerdictPass {
                origin: self.run_id.into(),
                counts,
                cases,
            },
            stamp,
        ))
    }
}

#[derive(serde::Deserialize)]
struct ReportRow {
    id: crate::CaseId,
    reported: crate::Reported,
    retries: Option<usize>,
    #[serde(default)]
    retry_count_unknown: bool,
}

impl ReportRow {
    fn zero_retry(&self) -> bool {
        use crate::Reported;
        !self.id.0.is_empty()
            && !self.retry_count_unknown
            && match self.reported {
                Reported::Passed => self.retries == Some(0),
                Reported::Skipped => self.retries.unwrap_or(0) == 0,
                _ => false,
            }
    }
}

/// The counts and case names of a complete pass judged from the target's own cases: every case
/// passed or skipped, none retried.
pub(super) fn judged_pass(target: &TargetReport) -> Option<(PassCounts, Vec<String>)> {
    if target.status != crate::verdict::TargetStatus::Passed || target.reused.is_some() {
        return None;
    }
    let counts = pass_counts(target)?;
    let names = target
        .cases
        .iter()
        .map(|row| format!("{:?}:{}", row.result.reported, row.result.id.0))
        .collect();
    Some((counts, names))
}

fn pass_counts(target: &TargetReport) -> Option<PassCounts> {
    if target.exit() != 0
        || !target.parts.is_empty()
        || target
            .cases
            .iter()
            .any(|row| !crate::case::proves_zero_retry_pass(std::slice::from_ref(&row.result)))
    {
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
    let (files_changed, toolchain_changed) = match expected.split_once(':') {
        Some((exp_inputs, exp_toolchain)) => (
            exp_inputs != before.inputs_digest(),
            exp_toolchain != before.toolchain_digest() || compiler_changed,
        ),
        None => (expected != before.digest(), compiler_changed),
    };
    match (files_changed, toolchain_changed) {
        (false, false) => None,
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
    let planned_group = matches!(
        run.map(|run| &run.kind),
        Some(fastgate_workspace::config::RunKind::Rust(rust)) if rust.build.group.is_some()
    );
    planned_group && built != Some("group")
}
