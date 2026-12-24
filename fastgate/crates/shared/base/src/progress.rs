//! What a running run does now, as the run writes it for everyone who looks at the
//! machine's queue: a view draws it, and nothing decides a result by it.

mod late;

pub use late::{Late, far_over, longest_late, ran_until_stop};

use fastgate_diag::room::ROOM;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// A target's display state. The final report determines whether the target passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Queued,
    Building,
    Running,
    Passed,
    Failed,
    NotRun,
}

impl State {
    pub fn ended(self) -> bool {
        matches!(self, Self::Passed | Self::Failed | Self::NotRun)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Building => "building",
            Self::Running => "running",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::NotRun => "not run",
        }
    }
}

/// The time left of what usually takes `usual`, `spent` after its start, for every view of a run.
/// `None` once the usual time is over: from then on nobody knows, and a number would be a guess.
pub fn time_left(usual: Duration, spent: Duration) -> Option<Duration> {
    usual.checked_sub(spent).filter(|left| !left.is_zero())
}

/// What of a run's `targets` has gone on longest far over its usual time, at `now_ms`, in the words
/// of [`longest_late`].
pub fn runs_long(targets: &[Target], now_ms: u64, took: impl Fn(u64) -> String) -> Option<String> {
    let named = targets.iter().map(|t| (t.name.as_str(), &t.late));
    let late = named.flat_map(|(name, late)| late.iter().map(move |late| (name, late)));
    longest_late(late, now_ms, took)
}

/// `web waits for room to start a command: available memory is …`.
pub fn waits_for_room(who: &str, why: &str) -> String {
    format!("{who} waits for {ROOM}: {why}")
}

/// All that a run says of itself while it runs. A reader leaves out what it does not know, so a
/// newer fastgate can say more in the same file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Doing {
    pub targets: Vec<Target>,
    /// The steps that its targets need, each once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
}

/// One step that targets of a running run need, such as a script that builds what they read.
/// Moments are Unix milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub name: String,
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
}

/// One target of a running run. Moments are Unix milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub name: String,
    pub state: State,
    /// When it started; `None` while it is queued, and for a pass that was reused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
    /// The filter of a run that was given `--filter` or `--case`, so it runs only some tests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// The median time of its full runs, or of those with the same filter; `None` with no history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usual_ms: Option<u64>,
    /// The tests that the newest of those runs judged; `None` with no history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<u64>,
    /// What the machine lacks, while a command of the target waits for room to start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits: Option<String>,
    /// The names of the steps it needs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    /// What of it has gone on far longer than it usually does, the longest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub late: Vec<Late>,
}
