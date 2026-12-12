//! The record each attempt of a case writes, `<attempt>.json` in its run's cases folder, and how a
//! run reads them back. An attempt records `started` before anything else and its end after; a
//! record still `started`, torn or unreadable is a broker failure, never a pass.

use fastgate_diag::{Diagnostic, codes::db as code};
use serde::Serialize;
use std::path::Path;
use std::process::ExitStatus;

/// The record each attempt writes in its run's cases folder, as `<attempt>.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CaseRecord {
    /// This attempt's own ID, 16 random hex digits: a retried case is a new attempt.
    pub attempt: String,
    pub case: Option<String>,
    pub copy: String,
    pub shard: usize,
    pub copy_ms: u64,
    pub copy_timings: crate::timing::CopyTimings,
    pub after_copy_ms: u64,
    pub child_ms: u64,
    pub before_drop_ms: u64,
    pub drop_ms: u64,
    pub drop_timings: crate::timing::DropTimings,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub drop_deferred: bool,
    /// [`STARTED`], `passed`, `failed`, `killed` (by a signal) or [`BROKER_FAILED`].
    pub status: &'static str,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    /// Why the test did not run on its own copy.
    pub error: Option<String>,
    /// Why the copy is not cleaned up yet. The test's result stands; the session's end retries.
    pub cleanup: Option<String>,
}

/// The status of an attempt that has not ended: its wrapper is running, or died.
pub const STARTED: &str = "started";

/// The status a case record holds when the wrapper itself failed: no copy, no server, a bad run
/// file or a failed hook. The test did not run on its own copy, so a report reads it as could-not-run,
/// never as a failed test.
pub const BROKER_FAILED: &str = "broker-failed";

/// The cases of the run whose records are in `cases_dir` that did not end with a result, each as
/// `(case, cause)`: the wrapper failed, died, or left a record that does not read. A folder that
/// cannot be read is one failure for every case, because no result in it can be trusted.
pub fn broker_failures(cases_dir: &Path) -> Vec<(String, String)> {
    let unread = |e: std::io::Error| {
        vec![(
            "(every case)".to_owned(),
            format!(
                "the case records in {} cannot be read: {e}",
                cases_dir.display()
            ),
        )]
    };
    let entries = match std::fs::read_dir(cases_dir) {
        Ok(e) => e,
        Err(e) => return unread(e),
    };
    let mut out = Vec::new();
    for entry in entries {
        let path = match entry {
            Ok(e) => e.path(),
            Err(e) => return unread(e),
        };
        let name = path.to_string_lossy();
        if !name.ends_with(".json") || name.ends_with(crate::lease::SUFFIX) {
            continue;
        }
        out.extend(failure_of(&path));
    }
    out.sort();
    out
}

fn failure_of(path: &Path) -> Option<(String, String)> {
    let doc: Option<serde_json::Value> = std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let field = |k: &str| doc.as_ref().and_then(|d| d[k].as_str()).map(str::to_owned);
    let case = field("case").unwrap_or_else(|| "(unnamed case)".into());
    match field("status").as_deref() {
        Some("passed" | "failed" | "killed") => None,
        Some(STARTED) => Some((
            case,
            "its wrapper ended without a result: it was killed or crashed".into(),
        )),
        Some(BROKER_FAILED) => Some((case, field("error").unwrap_or_default())),
        _ => Some((
            case,
            format!("{} does not read as a case record", path.display()),
        )),
    }
}

pub(crate) fn record_exit(status: &ExitStatus, rec: &mut CaseRecord) {
    use std::os::unix::process::ExitStatusExt;
    rec.exit_code = status.code();
    rec.signal = status.signal();
    rec.status = match status.code() {
        Some(0) => "passed",
        Some(_) => "failed",
        None => "killed",
    };
}

/// Write the attempt's record. A wrapper that cannot is refused: a test whose result nobody can
/// read must not run, and one that ran must not read as passed.
pub(crate) fn write_record(dir: &Path, rec: &CaseRecord) -> fastgate_diag::Result<()> {
    let json = serde_json::to_vec(rec).expect("a record serialises");
    fastgate_base::fs::atomic::write(&dir.join(format!("{}.json", rec.attempt)), &json)
        .map(|_| ())
        .map_err(|d| {
            Diagnostic::error(
                &code::CASE_NOT_RUN,
                format!("the case's record cannot be written: {}", d.cause),
            )
            .boxed()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_attempt_that_ended_with_a_result_is_not_a_broker_failure() {
        let dir = tempfile::tempdir().expect("temp");
        let rec = |attempt: &str, case: &str, status: &'static str| CaseRecord {
            attempt: attempt.into(),
            case: Some(case.into()),
            status,
            error: Some("why".into()),
            ..CaseRecord::default()
        };
        for r in [
            rec("a", "ok", "passed"),
            rec("b", "bad", "failed"),
            rec("c", "broke", BROKER_FAILED),
            rec("d", "died", STARTED),
        ] {
            write_record(dir.path(), &r).expect("written");
        }
        std::fs::write(dir.path().join("torn.json"), "{").expect("write");
        std::fs::write(dir.path().join("fgc_c.copy.json"), "{}").expect("write");
        let found = broker_failures(dir.path());
        let cases: Vec<&str> = found.iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(cases, ["(unnamed case)", "broke", "died"], "{found:?}");
        assert_eq!(found[1].1, "why");
        assert!(found[2].1.contains("killed or crashed"), "{found:?}");
        let gone = broker_failures(&dir.path().join("missing"));
        assert_eq!(gone.len(), 1, "an unreadable folder is a failure");
        assert!(write_record(&dir.path().join("missing"), &rec("e", "x", STARTED)).is_err());
    }
}
