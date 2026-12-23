//! One case's result in one shape for every runner.

pub mod junit;
pub mod output;
pub mod trx;

use fastgate_exec::process::left::Left;
use serde::Serialize;
use std::fmt;
use std::path::Path;
use std::time::Duration;

/// A case's stable ID within its target, such as `agent-gateway::manager tests::lease_expires`:
/// the test program, a space, and the test's name.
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

    /// Each way to read the ID as that of a case in a test file: the file below `root`, and the
    /// rest, which is empty for the file itself. A path may hold a space, and the part of it before
    /// one may be a file too, so there can be several, the one with the shortest file first.
    pub fn in_files(&self, root: &Path) -> Vec<(&str, &str)> {
        let spaces = self.0.match_indices(' ');
        let cuts = spaces.map(|(at, _)| (&self.0[..at], &self.0[at + 1..]));
        let all = cuts.chain([(self.0.as_str(), "")]);
        all.filter(|(file, _)| root.join(file).is_file()).collect()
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

/// Whether a result is that of an earlier run. Its time is that run's too, so the case is judged on
/// it, and no history counts it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Replay {
    #[default]
    No,
    /// The tool answered from a result that it saved.
    Tool,
    /// fastgate answered from the pass kept under the test program's own key, which holds
    /// everything the program is and reads, so the target's pass may rest on it.
    Program,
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
    /// A proved upper bound of the case's own time, when the runner gave no time of its own: the
    /// wall time of the case's own process, or the closing time of its suite. The judge holds it
    /// against the budget as it holds a time.
    #[serde(skip)]
    pub at_most: Option<Duration>,
    /// What the case printed, when it failed, as the runner kept it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub output: String,
    /// Captured text omitted at the runner's limit. The final run report accounts for it.
    #[serde(skip)]
    pub output_bytes_dropped: usize,
    /// The runner's one-line message, such as a panic's place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// What it left running, and how long the run waited for that after the case's own time.
    #[serde(skip)]
    pub left: Option<Left>,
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
    #[serde(skip)]
    pub replayed: Replay,
    /// The tool's earlier result stands only because the run is over a change that cannot reach the
    /// case. It proves nothing of the files as they are, so no pass of the target rests on it.
    #[serde(skip)]
    pub rested: bool,
}

impl CaseResult {
    pub(crate) fn flaky(&self) -> bool {
        self.reported == Reported::Passed && self.retried()
    }

    /// What the judge holds against the case's budget: its own time, else the bound of it.
    pub fn time_or_bound(&self) -> Option<Duration> {
        self.duration.or(self.at_most)
    }

    pub fn retried(&self) -> bool {
        self.retry_count_unknown || !self.earlier.is_empty()
    }

    /// Whether the runner said that the case was not tried again.
    pub(crate) fn retry_free(&self) -> bool {
        self.shows_no_retry() && (self.retries.is_some() || self.reported == Reported::Skipped)
    }

    /// Whether nothing says that the case was tried again. A JUnit report has no field of its own
    /// for a retry, so a report without one says nothing, and the exit code alone would say less.
    pub(crate) fn shows_no_retry(&self) -> bool {
        !self.retried() && self.retries.unwrap_or(0) == 0
    }

    /// The block a failing case gets in its target's log: its ID and outcome, the runner's
    /// message, what it left running and its whole output, because the failure view shows only the
    /// first lines.
    pub fn log_block(&self) -> String {
        let mut text = format!("---- {} ({:?}) ----", self.id, self.reported);
        let left = self.left.as_ref().map(|left| left.said("the case"));
        for part in [&self.message, &left, &Some(self.output.clone())] {
            if let Some(part) = part.as_ref().filter(|part| !part.is_empty()) {
                text.push('\n');
                text.push_str(part);
            }
        }
        text
    }

    pub fn new(id: CaseId, reported: Reported, duration: Option<Duration>) -> Self {
        Self {
            id,
            reported,
            duration,
            cpu: None,
            peak_bytes: None,
            at_most: None,
            output: String::new(),
            output_bytes_dropped: 0,
            message: None,
            left: None,
            earlier: Vec::new(),
            retries: None,
            retry_count_unknown: false,
            whole: false,
            replayed: Replay::No,
            rested: false,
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
}
