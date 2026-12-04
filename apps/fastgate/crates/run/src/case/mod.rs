//! One case's result in one shape for every runner.

pub mod junit;
pub(crate) mod output;

use serde::Serialize;
use std::fmt;
use std::time::Duration;

/// Cargo package names cannot contain a slash, so the prefix identifies built-in Rustdoc IDs.
pub(crate) const RUSTDOC_PREFIX: &str = "rustdoc/";

/// The shared Rust test-program ID from the package name and Cargo target.
pub(crate) fn rust_binary_id(krate: &str, name: &str, kind: &str) -> String {
    match kind {
        "lib" | "proc-macro" | "rlib" | "dylib" | "cdylib" | "staticlib" => krate.to_owned(),
        "test" => format!("{krate}::{name}"),
        "bin" | "example" | "bench" => format!("{krate}::{kind}/{name}"),
        _ => String::new(),
    }
}

/// A case's stable ID within its target, such as `agent-gateway::manager tests::lease_expires`
/// for Rust: the test program, a space, and the test's name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct CaseId(pub String);

impl CaseId {
    /// The case's own name, without its group: the text after the first space, or the whole ID
    /// when it has none. A test program's ID never holds a space, and a test's name may.
    pub fn name(&self) -> &str {
        self.0
            .split_once(' ')
            .map_or(self.0.as_str(), |(_, name)| name)
    }

    /// Automatic rustdoc cases and cases from a doctest binary.
    pub fn is_doctest(&self) -> bool {
        self.0.starts_with(RUSTDOC_PREFIX) || self.0.contains("::doctest ")
    }

    /// The group, such as the test program, when the ID has one.
    pub fn group(&self) -> Option<&str> {
        self.0.split_once(' ').map(|(group, _)| group)
    }
}

impl fmt::Display for CaseId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a runner says happened to a case. Budgets are judged later, from the case's own time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reported {
    Passed,
    Failed,
    /// The runner stopped the case at its time cap.
    TimedOut,
    /// The runner listed the case but did not run it, such as an ignored case.
    Skipped,
}

/// One case's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaseResult {
    pub id: CaseId,
    pub reported: Reported,
    /// The case's own time, as the runner measured it.
    #[serde(serialize_with = "ms")]
    pub duration: Option<Duration>,
    /// CPU charged to the case's owned process tree by the operating system.
    #[serde(skip)]
    pub cpu: Option<Duration>,
    /// Job peak memory on Windows, maximum waited process RSS on Unix.
    #[serde(skip)]
    pub peak_bytes: Option<u64>,
    /// A verified suite timing upper bound fits this case's budget.
    #[serde(skip)]
    pub(crate) within_budget: bool,
    /// What the case printed, when it failed, as the runner kept it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub output: String,
    /// Captured text omitted at the runner's limit. The final run report accounts for it.
    #[serde(skip)]
    pub output_bytes_dropped: usize,
    /// The runner's one-line message, such as a panic's place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The attempts before this one, each failed, with its time when the runner gave one: a
    /// runner that retries a failed case reports them, and the history keeps each.
    #[serde(skip)]
    pub earlier: Vec<Option<Duration>>,
    /// A reported retry count. An absent count means the report cannot prove zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retries: Option<usize>,
    /// The producer reported invalid retry metadata for the case.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub retry_count_unknown: bool,
    /// The case stands for a whole command with no report: it is the target's own run, which the
    /// target's history already holds, never a test case of its own.
    #[serde(skip)]
    pub whole: bool,
}

impl CaseResult {
    pub(crate) fn flaky(&self) -> bool {
        self.reported == Reported::Passed && self.retried()
    }

    pub(crate) fn retried(&self) -> bool {
        self.retry_count_unknown || !self.earlier.is_empty()
    }

    pub(crate) fn retry_free(&self) -> bool {
        !self.retried()
            && match self.reported {
                Reported::Skipped => self.retries.unwrap_or(0) == 0,
                _ => self.retries == Some(0),
            }
    }

    /// The block a failing case gets in its target's log: its ID and outcome, the runner's
    /// message and its whole output, because the failure view shows only the first lines.
    pub fn log_block(&self) -> String {
        let mut text = format!("---- {} ({:?}) ----", self.id, self.reported);
        for part in [self.message.as_deref().unwrap_or_default(), &self.output] {
            if !part.is_empty() {
                text.push('\n');
                text.push_str(part);
            }
        }
        text
    }

    /// Adds report fields that were not present as complete fields in the stream.
    pub fn details_beyond(&self, logged: &Self) -> Option<String> {
        let mut text = format!(
            "---- {} ({:?}, from the final report) ----",
            self.id, self.reported
        );
        let mut added = false;
        for (label, current, prior) in [
            (
                "message",
                self.message.as_deref(),
                logged.message.as_deref(),
            ),
            (
                "output",
                Some(self.output.as_str()),
                Some(logged.output.as_str()),
            ),
        ] {
            if let Some(part) = current.filter(|part| !part.is_empty() && Some(*part) != prior) {
                text.push_str(&format!("\nReport {label}:\n{part}"));
                added = true;
            }
        }
        added.then_some(text)
    }

    pub fn new(id: CaseId, reported: Reported, duration: Option<Duration>) -> Self {
        Self {
            id,
            reported,
            duration,
            cpu: None,
            peak_bytes: None,
            within_budget: false,
            output: String::new(),
            output_bytes_dropped: 0,
            message: None,
            earlier: Vec::new(),
            retries: None,
            retry_count_unknown: false,
            whole: false,
        }
    }
}

/// Checks the retry proof in verified report rows. At least one case must pass, each pass
/// must report zero retries, and skipped cases may omit their retry counts.
pub fn proves_zero_retry_pass(rows: &[CaseResult]) -> bool {
    rows.iter().any(|row| row.reported == Reported::Passed)
        && rows.iter().all(|row| {
            !row.id.0.is_empty()
                && matches!(row.reported, Reported::Passed | Reported::Skipped)
                && row.retry_free()
        })
}

/// A runner may round a streamed duration to milliseconds in its final report. Treat different budget outcomes as a contradiction only beyond that rounding.
pub(crate) fn budget_conflict(
    streamed: Option<Duration>,
    report: Option<Duration>,
    budget: Option<Duration>,
) -> bool {
    match (streamed, report, budget) {
        (Some(streamed), Some(report), Some(budget)) => {
            (streamed > budget) != (report > budget)
                && streamed.abs_diff(report) > Duration::from_nanos(500_001)
        }
        _ => false,
    }
}

fn ms<S: serde::Serializer>(d: &Option<Duration>, s: S) -> Result<S::Ok, S::Error> {
    match d {
        Some(d) => s.serialize_f64(d.as_secs_f64() * 1000.0),
        None => s.serialize_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_needs_at_least_one_pass_with_explicit_zero_retries() {
        let row = |id: &str, reported| CaseResult::new(CaseId(id.to_owned()), reported, None);
        let mut pass = row("pass", Reported::Passed);
        let mut skip = row("skip", Reported::Skipped);
        assert!(!proves_zero_retry_pass(&[]));
        assert!(!proves_zero_retry_pass(std::slice::from_ref(&skip)));
        assert!(!proves_zero_retry_pass(std::slice::from_ref(&pass)));

        pass.retries = Some(0);
        assert!(proves_zero_retry_pass(&[pass.clone(), skip.clone()]));
        assert!(!proves_zero_retry_pass(&[
            pass.clone(),
            row("other-pass", Reported::Passed),
        ]));
        assert!(!proves_zero_retry_pass(&[
            pass.clone(),
            row("failure", Reported::Failed),
        ]));

        skip.retry_count_unknown = true;
        assert!(!proves_zero_retry_pass(&[pass.clone(), skip.clone()]));
        skip.retry_count_unknown = false;
        skip.retries = Some(1);
        assert!(!proves_zero_retry_pass(&[pass.clone(), skip]));
        pass.earlier.push(None);
        assert!(!proves_zero_retry_pass(std::slice::from_ref(&pass)));
        pass.earlier.clear();
        pass.retries = Some(1);
        assert!(!proves_zero_retry_pass(&[pass]));
    }

    #[test]
    fn report_message_matching_a_heading_or_stream_output_is_still_shown() {
        let mut streamed =
            CaseResult::new(CaseId("runner same-text".into()), Reported::Failed, None);
        streamed.output = "other text includes same-text".to_owned();
        let mut report = streamed.clone();
        report.message = Some("same-text".to_owned());
        let added = report
            .details_beyond(&streamed)
            .expect("the missing message");
        assert!(added.contains("Report message:\nsame-text"));
        assert!(!added.contains("Report output:"));
    }
}
