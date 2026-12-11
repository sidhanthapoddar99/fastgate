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
    /// The pass a target's report proves, and the report file that proves it when its runner
    /// writes one. A Rust target's cases come from fastgate's own runner, so its judged cases are
    /// the proof.
    pub(super) fn proved_pass(
        &self,
        target: &TargetReport,
    ) -> Option<(VerdictPass, Option<InputStamp>)> {
        let run = self.loaded.config.runs.get(&target.name)?;
        if matches!(run.kind, RunKind::Rust(_)) {
            let (counts, names) = judged_pass(target)?;
            let cases = self.store.verdict_cases(names.iter().map(String::as_str));
            let origin = self.run_id.into();
            return Some((
                VerdictPass {
                    origin,
                    counts,
                    cases,
                },
                None,
            ));
        }
        let (pass, stamp) = self.reported_pass(target)?;
        Some((pass, Some(stamp)))
    }

    fn reported_pass(&self, target: &TargetReport) -> Option<(VerdictPass, InputStamp)> {
        let counts = pass_counts(target)?;
        let folder =
            crate::folder::Folder::open_private(&self.dir.path().join(&target.name)).ok()?;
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
