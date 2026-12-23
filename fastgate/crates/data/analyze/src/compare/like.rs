//! Which runs are alike. Two runs are when they had the same words and the same work: the same
//! targets ran, and the same ones answered from an earlier pass. Two times of a target are when it
//! ran whole for the same command.

use super::judge::{Change, Side};
use crate::numbers::{core_of, core_time, past_wait, phase, share};
use fastgate_analytics::commands::{Cases, Command, TargetCost};
use fastgate_analytics::outcome;
use serde::Serialize;
use std::time::Duration;

/// What runs of the same command, with the same work, have in common.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct RunKey {
    pub project: String,
    pub command: String,
    pub args: Vec<String>,
    /// The targets that ran, and those whose earlier pass stood in, by name.
    pub ran: Vec<String>,
    pub reused: Vec<String>,
}

impl RunKey {
    /// `None` for a run whose words are not kept.
    pub(super) fn of(run: &Command) -> Option<Self> {
        let (ran, reused) = Self::work_of(run);
        Some(Self {
            project: run.project.clone(),
            command: run.command.clone(),
            args: run.args.clone()?,
            ran,
            reused,
        })
    }

    /// The targets that ran and those that were reused, each in the order of their names.
    pub(super) fn work_of(run: &Command) -> (Vec<String>, Vec<String>) {
        let mut ran: Vec<String> = run.targets.iter().map(|t| t.target.clone()).collect();
        let mut reused: Vec<String> = run.reused.iter().map(|r| r.target.clone()).collect();
        ran.sort_unstable();
        reused.sort_unstable();
        (ran, reused)
    }
}

/// What times of one target have in common.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct TargetKey {
    pub project: String,
    pub target: String,
    /// `test`, or the gate's step.
    pub kind: String,
    /// What was asked for, such as `run` or `gate`.
    pub command: String,
}

impl TargetKey {
    pub(crate) fn of(run: &Command, target: &TargetCost) -> Self {
        Self {
            project: run.project.clone(),
            target: target.target.clone(),
            kind: target.kind.clone(),
            command: run.command.clone(),
        }
    }
}

/// Whether the target ran all its cases, and all were green.
pub(crate) fn is_whole_and_green(run: &Command, target: &TargetCost) -> bool {
    run.filter.is_none() && target.status == outcome::PASSED
}

/// What one run, or one target of it, adds to its group.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sample {
    time: Option<Duration>,
    core: Option<Duration>,
    /// What a target built and tested, without its waits for other targets.
    work: Option<Duration>,
    /// How many cases were judged.
    cases: Option<u64>,
}

impl Sample {
    /// Without its wait in line, which says how busy the machine was and nothing of the run.
    pub(super) fn run(run: &Command) -> Self {
        Self {
            time: past_wait(run),
            core: core_of(run).whole(),
            work: None,
            cases: run.targets.iter().map(|t| judged(t.cases.as_ref())).sum(),
        }
    }

    pub(crate) fn target(target: &TargetCost) -> Self {
        Self {
            time: Some(target.wall),
            core: core_time(target),
            work: phase(target, |p| {
                Some(p.build.unwrap_or_default() + p.test.unwrap_or_default())
            }),
            cases: judged(target.cases.as_ref()),
        }
    }

    pub(crate) fn time_ms(&self) -> Option<f64> {
        self.time.map(ms)
    }

    pub(crate) fn core_ms(&self) -> Option<f64> {
        self.core.map(ms)
    }

    pub(crate) fn work_ms(&self) -> Option<f64> {
        self.work.map(ms)
    }

    pub(crate) fn work_ms_per_case(&self) -> Option<f64> {
        let cases = self.cases().filter(|cases| *cases > 0.0)?;
        Some(self.work_ms()? / cases)
    }

    pub(crate) fn cases(&self) -> Option<f64> {
        self.cases
            .and_then(|n| u32::try_from(n).ok())
            .map(f64::from)
    }

    /// How many threads were busy on average: the utilisation, without the number of threads that
    /// were there. The time is the core time divided by it.
    pub(crate) fn threads_used(&self) -> Option<f64> {
        share(self.core?, self.time?)
    }
}

fn judged(cases: Option<&Cases>) -> Option<u64> {
    cases.map(|cases| u64::from(cases.passed) + u64::from(cases.failed))
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// The three numbers of some runs that are alike.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sides {
    pub time_ms: Side,
    pub core_ms: Side,
    pub threads_used: Side,
}

impl Sides {
    pub(crate) fn of(samples: &[Sample]) -> Self {
        let side = |number: fn(&Sample) -> Option<f64>| Side::of(samples.iter().map(number));
        Self {
            time_ms: side(Sample::time_ms),
            core_ms: side(Sample::core_ms),
            threads_used: side(Sample::threads_used),
        }
    }
}

/// The three numbers on both sides. The core time says how much work there was, and the threads
/// used how well it was spread, so the two never stand as one.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Changes {
    pub time_ms: Change,
    pub core_ms: Change,
    pub threads_used: Change,
}

impl Changes {
    pub(crate) fn between(before: &[Sample], after: &[Sample]) -> Self {
        let (before, after) = (Sides::of(before), Sides::of(after));
        Self {
            time_ms: Change::between(before.time_ms, after.time_ms),
            core_ms: Change::between(before.core_ms, after.core_ms),
            threads_used: Change::between(before.threads_used, after.threads_used),
        }
    }

    pub(super) fn all(&self) -> [&Change; 3] {
        [&self.time_ms, &self.core_ms, &self.threads_used]
    }
}

/// How many runs a side has, and how many cases the middle one of them judged.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    pub runs: usize,
    /// `None` when no run says.
    pub cases: Option<u64>,
}

impl Group {
    pub(super) fn of(samples: &[Sample]) -> Self {
        let mut cases: Vec<u64> = samples.iter().filter_map(|sample| sample.cases).collect();
        cases.sort_unstable();
        Self {
            runs: samples.len(),
            cases: crate::numbers::middle_at(cases.len()).map(|at| cases[at]),
        }
    }
}
