//! What a runner saw while a run went on: a target started or ended, the first failure's
//! neighbourhood began, or a case ended. It feeds the run's progress model, its log and its live
//! lines. It is an observation only: the settled report alone decides the verdict.

use crate::runview::failures::Failure;
use crate::runview::model::State;
use fast_gate_run::driver::{CaseEvent, Event};
use fast_gate_run::{Reported, TargetStatus};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Seen {
    /// A target, or one part of it, started.
    Start {
        target: String,
        part: Option<String>,
    },
    /// The first failure's neighbourhood started, in a target or one part of it.
    Around {
        target: String,
        part: Option<String>,
    },
    Case(Box<CaseSeen>),
    End {
        target: String,
        status: Ended,
    },
}

/// One case that ended, as shown: its ID is masked as in the logs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseSeen {
    pub target: String,
    pub part: Option<String>,
    pub case: String,
    pub outcome: Outcome,
    pub ms: Option<u64>,
    /// The failure as an agent reads it, for a failed or timed-out case.
    pub failure: Option<Failure>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Passed,
    Failed,
    TimedOut,
    Skipped,
}

impl Outcome {
    pub fn failed(self) -> bool {
        matches!(self, Self::Failed | Self::TimedOut)
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Passed => "pass",
            Self::Failed => "FAIL",
            Self::TimedOut => "TIMEOUT",
            Self::Skipped => "skip",
        }
    }
}

/// A target's status as its judged report gave it when it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    Passed,
    Failed,
    NotRun,
    NoTests,
}

impl Ended {
    pub fn state(self) -> State {
        match self {
            Self::Passed => State::Passed,
            Self::Failed => State::Failed,
            Self::NotRun | Self::NoTests => State::NotRun,
        }
    }
}

impl Seen {
    /// The runner's event as seen, with the failure filled in for a failed case while `failures`
    /// allows. `rerun` is how the run was started, for the failure's rerun command.
    pub fn of(event: Event<'_>, rerun: &str, failures: bool) -> Self {
        match event {
            Event::Start { target, part } => Self::Start {
                target: target.into(),
                part: part.map(str::to_owned),
            },
            Event::Around { target, part } => Self::Around {
                target: target.into(),
                part: part.map(str::to_owned),
            },
            Event::End(name, status) => Self::End {
                target: name.into(),
                status: match status {
                    TargetStatus::Passed => Ended::Passed,
                    TargetStatus::Failed => Ended::Failed,
                    TargetStatus::NotRun => Ended::NotRun,
                    TargetStatus::NoTests => Ended::NoTests,
                },
            },
            Event::Case(case) => Self::Case(Box::new(case_seen(&case, rerun, failures))),
        }
    }
}

fn case_seen(case: &CaseEvent<'_>, rerun: &str, failures: bool) -> CaseSeen {
    let outcome = match case.result.reported {
        Reported::Passed => Outcome::Passed,
        Reported::Failed => Outcome::Failed,
        Reported::TimedOut => Outcome::TimedOut,
        Reported::Skipped => Outcome::Skipped,
    };
    CaseSeen {
        target: case.target.into(),
        part: case.part.map(str::to_owned),
        case: case.result.id.0.clone(),
        outcome,
        ms: case
            .result
            .duration
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
        failure: failures
            .then(|| crate::runview::failures::observed(case, rerun))
            .flatten(),
    }
}
