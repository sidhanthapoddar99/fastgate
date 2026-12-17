//! What each target of a running run does now, as the run writes it for everyone who looks at the
//! machine's queue: a view draws it, and nothing decides a result by it.

use serde::{Deserialize, Serialize};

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
    /// The median time of its full runs; `None` with no history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usual_ms: Option<u64>,
    /// The tests its newest full run judged; `None` with no history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<u64>,
}
