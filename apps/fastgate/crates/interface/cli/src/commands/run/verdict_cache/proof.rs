//! The masked JUnit report and the judgment must both prove a zero-retry pass.

use super::Run;
use fastgate_cache::{
    input::{InputKind, InputStamp, declared_input},
    ordinary::{PassCounts, VerdictPass},
};
use fastgate_run::session::TargetReport;
use std::num::NonZeroUsize;

impl Run<'_> {
    pub(super) fn proved_pass(&self, target: &TargetReport) -> Option<(VerdictPass, InputStamp)> {
        let counts = pass_counts(target)?;
        let folder =
            fastgate_run::folder::Folder::open_private(&self.dir.path().join(&target.name)).ok()?;
        let path = folder.path().join("report.json");
        let stamp =
            declared_input(&self.loaded.root, path.clone(), InputKind::NativeContent).ok()?;
        let bytes = folder.read_bounded("report.json", 16 << 20).ok()??;
        let rows: Vec<ReportRow> = serde_json::from_slice(&bytes).ok()?;
        if rows
            .iter()
            .filter(|row| row.reported == fastgate_run::Reported::Passed)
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
    id: fastgate_run::CaseId,
    reported: fastgate_run::Reported,
    retries: Option<usize>,
    #[serde(default)]
    retry_count_unknown: bool,
}

impl ReportRow {
    fn zero_retry(&self) -> bool {
        use fastgate_run::Reported;
        !self.id.0.is_empty()
            && !self.retry_count_unknown
            && match self.reported {
                Reported::Passed => self.retries == Some(0),
                Reported::Skipped => self.retries.unwrap_or(0) == 0,
                _ => false,
            }
    }
}

fn pass_counts(target: &TargetReport) -> Option<PassCounts> {
    if target.exit() != 0
        || !target.parts.is_empty()
        || target.cases.iter().any(|row| {
            !fastgate_run::case::proves_zero_retry_pass(std::slice::from_ref(&row.result))
        })
    {
        return None;
    }
    Some(PassCounts {
        passed: NonZeroUsize::new(target.cases.len())?,
        skipped: target.skipped,
    })
}
