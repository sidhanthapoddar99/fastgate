//! One case's result in one shape for every runner.

pub mod junit;

use serde::Serialize;
use std::fmt;
use std::time::Duration;

/// A case's stable ID within its target, such as `agent-gateway::manager tests::lease_expires`
/// for nextest: the test program, a space, and the test's name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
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
    /// What the case printed, when it failed, as the runner kept it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub output: String,
    /// The runner's one-line message, such as a panic's place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The attempts before this one, each failed, with its time when the runner gave one: a
    /// runner that retries a failed case reports them, and the history keeps each.
    #[serde(skip)]
    pub earlier: Vec<Option<Duration>>,
    /// The case stands for a whole command with no report: it is the target's own run, which the
    /// target's history already holds, never a test case of its own.
    #[serde(skip)]
    pub whole: bool,
}

impl CaseResult {
    /// The block a failing case gets in its target's log: its ID and outcome, the runner's
    /// message and its whole output, because the failure view shows only the first lines.
    pub fn log_block(&self) -> String {
        let mut text = format!("---- {} ({:?}) ----", self.id, self.reported);
        for part in [self.message.as_deref().unwrap_or_default(), &self.output] {
            if !part.trim().is_empty() {
                text.push('\n');
                text.push_str(part.trim_end());
            }
        }
        text
    }

    /// The block for the log with only the parts `logged` does not already hold, as when the final
    /// report gives a message or output the stream did not; `None` when it holds them all.
    pub fn details_beyond(&self, logged: &str) -> Option<String> {
        let mut text = format!(
            "---- {} ({:?}, from the final report) ----",
            self.id, self.reported
        );
        let mut added = false;
        for part in [self.message.as_deref().unwrap_or_default(), &self.output] {
            let part = part.trim_end();
            if !part.trim().is_empty() && !logged.contains(part) {
                text.push('\n');
                text.push_str(part);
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
            output: String::new(),
            message: None,
            earlier: Vec::new(),
            whole: false,
        }
    }
}

fn ms<S: serde::Serializer>(d: &Option<Duration>, s: S) -> Result<S::Ok, S::Error> {
    match d {
        Some(d) => s.serialize_f64(d.as_secs_f64() * 1000.0),
        None => s.serialize_none(),
    }
}
