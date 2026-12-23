//! Which runs are alike. Two runs are when they had the same words and the same work: the same
//! targets ran, and the same ones answered from an earlier pass. Two times of a target are when it
//! ran whole for the same command.

use super::judge::{Change, Side, Verdict};
use crate::numbers::{core_of, core_time, past_wait, phase, share, waited};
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
    /// Without what is known of its waits for others.
    time: Option<Duration>,
    /// Without every wait for others, and so perhaps less than it took. `None` when nobody recorded
    /// the waits.
    surely: Option<Duration>,
    waited: Option<Duration>,
    core: Option<Duration>,
    /// What a target built and tested, which holds no wait for other targets.
    work: Option<Duration>,
    surely_work: Option<Duration>,
    /// How many cases were judged.
    cases: Option<u64>,
}

impl Sample {
    /// Without its wait in line, which says how busy the machine was and nothing of the run.
    pub(super) fn run(run: &Command) -> Self {
        let time = past_wait(run);
        Self {
            time,
            surely: time,
            waited: None,
            core: core_of(run).whole(),
            work: None,
            surely_work: None,
            cases: run.targets.iter().map(|t| judged(t.cases.as_ref())).sum(),
        }
    }

    pub(crate) fn target(target: &TargetCost) -> Self {
        let waited = waited(target);
        let own = target.wall.saturating_sub(waited.unwrap_or_default());
        // Other cases of the target can have run while one waited for the broker.
        let broker = waited.and(target.waits.broker);
        let work = phase(target, |p| {
            Some(p.build.unwrap_or_default() + p.test.unwrap_or_default())
        });
        let without = |time: Duration| Some(time.saturating_sub(broker?));
        Self {
            time: Some(own),
            surely: without(own),
            waited,
            core: core_time(target),
            work,
            surely_work: work.and_then(without),
            cases: judged(target.cases.as_ref()),
        }
    }

    pub(crate) fn cases(&self) -> Option<f64> {
        self.cases
            .and_then(|n| u32::try_from(n).ok())
            .map(f64::from)
    }

    fn for_each_case(&self, time: Option<Duration>) -> Option<f64> {
        let cases = self.cases().filter(|cases| *cases > 0.0)?;
        Some(ms(time?) / cases)
    }
}

/// A number of a sample, and what waits for others can have to do with it.
#[derive(Clone, Copy)]
pub(crate) struct Number {
    pub(crate) of: fn(&Sample) -> Option<f64>,
    /// The number without any wait, so on the side that a wait would make slower only this proves
    /// that something else did. `None` for a number that no wait changes.
    without_waits: Option<fn(&Sample) -> Option<f64>>,
    /// What a longer wait makes of the number.
    waiting: Verdict,
}

impl Number {
    pub(crate) const TIME: Self = Self {
        of: |sample| sample.time.map(ms),
        without_waits: Some(|sample| sample.surely.map(ms)),
        waiting: Verdict::More,
    };
    pub(crate) const CORE: Self = Self {
        of: |sample| sample.core.map(ms),
        without_waits: None,
        waiting: Verdict::NoClearDifference,
    };
    /// How many threads were busy on average: the utilisation, without the number of threads that
    /// were there. The time is the core time divided by it.
    pub(crate) const THREADS_USED: Self = Self {
        of: |sample| share(sample.core?, sample.time?),
        without_waits: Some(|sample| share(sample.core?, sample.surely?)),
        waiting: Verdict::Less,
    };
    pub(crate) const WORK: Self = Self {
        of: |sample| sample.work.map(ms),
        without_waits: Some(|sample| sample.surely_work.map(ms)),
        waiting: Verdict::More,
    };
    pub(crate) const WORK_PER_CASE: Self = Self {
        of: |sample| sample.for_each_case(sample.work),
        without_waits: Some(|sample| sample.for_each_case(sample.surely_work)),
        waiting: Verdict::More,
    };

    pub(crate) fn side<'a>(self, samples: impl IntoIterator<Item = &'a Sample>) -> Side {
        Side::of(samples.into_iter().map(self.of))
    }

    pub(crate) fn change(self, before: &[Sample], after: &[Sample]) -> Change {
        let judged = |was: Self, is: Self| Change::between(was.side(before), is.side(after));
        let change = judged(self, self);
        Change {
            can_be_waiting: self.can_be_waiting(change.verdict, |was, is| judged(was, is).verdict),
            ..change
        }
    }

    /// Whether the clear `verdict` goes away when the side that waits would make slower is taken
    /// without its waits. `judged` gives the verdict on the number of each side.
    pub(super) fn can_be_waiting(
        self,
        verdict: Verdict,
        judged: impl Fn(Self, Self) -> Verdict,
    ) -> bool {
        let Some(of) = self.without_waits.filter(|_| verdict.is_clear()) else {
            return false;
        };
        let surely = Self { of, ..self };
        let without = match verdict == self.waiting {
            true => judged(self, surely),
            false => judged(surely, self),
        };
        without != verdict
    }
}

fn judged(cases: Option<&Cases>) -> Option<u64> {
    cases.map(|cases| u64::from(cases.passed) + u64::from(cases.failed))
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// The numbers of some runs that are alike.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sides {
    /// Without what is known of the waits for others.
    pub time_ms: Side,
    /// How long a target waited for others and ran nothing itself.
    pub waited_ms: Side,
    pub core_ms: Side,
    pub threads_used: Side,
}

impl Sides {
    pub(crate) fn of(samples: &[Sample]) -> Self {
        Self {
            time_ms: Number::TIME.side(samples),
            waited_ms: Side::of(samples.iter().map(|sample| sample.waited.map(ms))),
            core_ms: Number::CORE.side(samples),
            threads_used: Number::THREADS_USED.side(samples),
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
        Self {
            time_ms: Number::TIME.change(before, after),
            core_ms: Number::CORE.change(before, after),
            threads_used: Number::THREADS_USED.change(before, after),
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
