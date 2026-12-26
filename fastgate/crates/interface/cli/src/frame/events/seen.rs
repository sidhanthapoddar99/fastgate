//! What a runner saw while a run went on: a target started or ended, the first failure's
//! neighbourhood began, or a case ended. It feeds the run's progress model, its log and its live
//! lines. It is an observation only: the settled report alone decides the verdict.

use crate::runview::failures::Failure;
use fastgate_base::progress::State;
use fastgate_base::time::millis;
use fastgate_diag::room::Room;
use fastgate_exec::process::room::Told;
use fastgate_run::driver::{CaseEvent, Event};
use fastgate_run::{Reported, TargetStatus, running};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Seen {
    /// A target, or one part of it, started.
    Start {
        target: String,
        part: Option<String>,
    },
    Build {
        target: String,
        part: Option<String>,
        active: bool,
    },
    /// A unit of a gate's own `rung`, such as Clippy on the lint rung, is left to run. Its start
    /// and its end are told as those of a target.
    Unit {
        rung: String,
        name: String,
    },
    /// The run waits, before its first command, for the start of a tool that may install it.
    Tool {
        why: String,
    },
    /// A start waits long for systemd.
    Systemd,
    /// The first failure's neighbourhood started, in a target or one part of it.
    Around {
        target: String,
        part: Option<String>,
    },
    Case(Box<CaseSeen>),
    /// A command of a target, or of a step it needs, waits until the machine has room for it.
    Waits {
        target: String,
        part: Option<String>,
        why: String,
    },
    /// Such a wait is over.
    Waited {
        target: String,
        part: Option<String>,
        room: Room,
    },
    End {
        target: String,
        status: Ended,
    },
    /// The tests of a target, or of one part of it, that have run for a while: all of them, in
    /// place of those told before. It comes only when they are others than before.
    Tests {
        target: String,
        part: Option<String>,
        tests: Vec<LongTest>,
    },
    /// A step that targets of the run need started, or ended, and then whether it passed.
    Step {
        name: String,
        passed: Option<bool>,
    },
}

/// One case that ended, as shown: its ID is masked as in the logs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CaseSeen {
    pub target: String,
    pub part: Option<String>,
    pub case: String,
    pub outcome: Outcome,
    pub ms: Option<u64>,
    /// The failure as an agent reads it, for a failed or timed-out case.
    pub failure: Option<Failure>,
}

/// A test that has run for a while. It says how long and not since when, because the clock of
/// another machine may differ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LongTest {
    pub test: String,
    pub ran_ms: u64,
    /// The time that 19 of 20 of its passes stayed within.
    pub usual_ms: Option<u64>,
    /// What it may take at most.
    pub cap_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    Passed,
    Failed,
    TimedOut,
    Skipped,
}

impl Outcome {
    pub(crate) fn failed(self) -> bool {
        matches!(self, Self::Failed | Self::TimedOut)
    }

    pub(crate) fn word(self) -> &'static str {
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
pub(crate) enum Ended {
    Passed,
    Failed,
    NotRun,
    NoTests,
}

impl Ended {
    pub(crate) fn state(self) -> State {
        match self {
            Self::Passed => State::Passed,
            Self::Failed => State::Failed,
            Self::NotRun | Self::NoTests => State::NotRun,
        }
    }
}

impl Seen {
    /// A stored pass answered `target`: it ends without a start.
    pub(crate) fn reused(target: &str) -> Self {
        Self::End {
            target: target.to_owned(),
            status: Ended::Passed,
        }
    }

    /// The wait of a start in a target, or in its `part`, once it is long enough to show.
    pub(crate) fn told(told: Told<'_>, target: String, part: Option<String>) -> Option<Self> {
        Some(match told {
            Told::Began(_) | Told::Ended(_) => return None,
            Told::Waits(why) => Self::Waits {
                target,
                part,
                why: why.to_owned(),
            },
            Told::Over(room) => Self::Waited {
                target,
                part,
                room: room.clone(),
            },
        })
    }

    /// The tests that have run for a while, as the engine told of them.
    pub(crate) fn tests(told: &running::Told<'_>) -> Self {
        let tests = told.tests.iter().map(|test| LongTest {
            test: test.test.clone(),
            ran_ms: millis(test.ran),
            usual_ms: test.usual.map(millis),
            cap_ms: millis(test.cap),
        });
        Self::Tests {
            target: told.target.into(),
            part: told.part.map(str::to_owned),
            tests: tests.collect(),
        }
    }

    /// The runner's event as seen, with the failure filled in for a failed case while `failures`
    /// allows. `rerun` is how the run was started, for the failure's rerun command.
    pub(crate) fn of(event: Event<'_>, rerun: &str, failures: bool) -> Self {
        match event {
            Event::Start { target, part } => Self::Start {
                target: target.into(),
                part: part.map(str::to_owned),
            },
            Event::Build {
                target,
                part,
                active,
            } => Self::Build {
                target: target.into(),
                part: part.map(str::to_owned),
                active,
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
            Event::Step(name, passed) => Self::Step {
                name: name.into(),
                passed,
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
        ms: case.result.duration.map(millis),
        failure: failures
            .then(|| crate::runview::failures::observed(case, rerun))
            .flatten(),
    }
}
