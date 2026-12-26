//! One model of a running `fastgate run`: per target its state, the cases done and failed, the
//! cases it expects, the time spent and the time left; for the whole run the same, and where the
//! run waits in the machine queue. Every view of a run draws this one model, so two views never
//! disagree. It only draws: nothing here decides a result, and an estimate never changes what
//! runs. Every time is passed in, so the estimates are tested on a fake clock.

pub(crate) mod human;
mod late;
mod rungs;

use fastgate_base::progress::{self, Doing, Late, State, time_left};
use fastgate_base::time::millis;
use fastgate_status::wait::QueueWait;
use late::Long;
use serde::Serialize;
use std::time::{Duration, Instant};

/// What a run expects of one target before it starts, from the timings store.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Planned {
    pub name: String,
    /// What it was asked for, when it runs only some cases.
    pub filter: Option<String>,
    /// The median time of its full runs, or of those with the same filter; `None` with no history.
    pub median: Option<Duration>,
    /// The cases that the newest of those runs judged; `None` with no history.
    pub cases: Option<usize>,
    /// The steps it needs.
    pub needs: Vec<String>,
}

/// One step that targets of the run need.
#[derive(Debug, Clone)]
struct Step {
    name: String,
    state: State,
    /// How many workers run it now.
    running: usize,
    started: Option<Instant>,
    ended: Option<Instant>,
}

#[derive(Debug, Clone)]
struct Target {
    plan: Planned,
    /// The rung of a gate that it is a unit of; `None` for a target.
    rung: Option<String>,
    state: State,
    done: usize,
    failed: usize,
    started: Option<Instant>,
    ended: Option<Instant>,
    /// What the machine lacks for each of its commands that waits for room to start.
    waits: Vec<String>,
    /// Parts may build at the same time. Compare the whole group with its usual time
    /// only after the last build releases its tests.
    builds: usize,
    ready: Option<Instant>,
    /// The tests that have run for a while.
    long: Vec<Long>,
}

impl Target {
    fn queued(plan: Planned, rung: Option<String>) -> Self {
        Self {
            plan,
            rung,
            state: State::Queued,
            done: 0,
            failed: 0,
            started: None,
            ended: None,
            waits: Vec::new(),
            builds: 0,
            ready: None,
            long: Vec::new(),
        }
    }

    fn becomes(&mut self, state: State) -> bool {
        std::mem::replace(&mut self.state, state) != state
    }

    fn label(&self) -> String {
        progress::label(self.rung.as_deref(), &self.plan.name)
    }
}

/// The model of one run.
#[derive(Debug, Clone)]
pub(crate) struct Model {
    origin: Instant,
    targets: Vec<Target>,
    /// Those that the targets need, each once.
    steps: Vec<Step>,
    /// The targets run one after another in one lease, as one lane; otherwise each target is a
    /// lane of its own.
    serial: bool,
    /// Where the run waits, and when that was read.
    queue: Option<(QueueWait, Instant)>,
}

impl Model {
    pub(crate) fn new(origin: Instant, planned: Vec<Planned>) -> Self {
        let mut steps: Vec<Step> = Vec::new();
        for name in planned.iter().flat_map(|plan| &plan.needs) {
            if steps.iter().all(|step| step.name != *name) {
                steps.push(Step {
                    name: name.clone(),
                    state: State::Queued,
                    running: 0,
                    started: None,
                    ended: None,
                });
            }
        }
        Self {
            origin,
            steps,
            targets: (planned.into_iter())
                .map(|plan| Target::queued(plan, None))
                .collect(),
            serial: false,
            queue: None,
        }
    }

    /// The targets run one after another, so their times add up.
    pub(crate) fn serial(&mut self) {
        self.serial = true;
    }

    /// Where the run waits now, or `None` once it holds its lease.
    pub(crate) fn waiting(&mut self, wait: Option<QueueWait>, now: Instant) {
        self.queue = wait.map(|wait| (wait, now));
    }

    /// Whether the target's state changed, as [`Model::case`] and [`Model::end`] say too.
    pub(crate) fn start(&mut self, name: &str, now: Instant) -> bool {
        self.queue = None;
        self.target(name).is_some_and(|t| {
            if t.state.ended() {
                // The last round of a gate starts it once more.
                *t = Target::queued(t.plan.clone(), t.rung.take());
            }
            t.started.get_or_insert(now);
            // A unit has no tests that say when it is built.
            t.becomes(match t.rung {
                Some(_) => State::Running,
                None => State::Building,
            })
        })
    }

    pub(crate) fn build(&mut self, name: &str, active: bool, now: Instant) -> bool {
        let Some(t) = self.target(name).filter(|t| !t.state.ended()) else {
            return false;
        };
        if active {
            t.builds += 1;
            t.builds == 1
        } else if t.builds > 0 {
            t.builds -= 1;
            if t.builds == 0 {
                t.ready = Some(now);
                return true;
            }
            false
        } else {
            false
        }
    }

    pub(crate) fn case(&mut self, name: &str, failed: bool, now: Instant) -> bool {
        self.queue = None;
        self.target(name).is_some_and(|t| {
            t.started.get_or_insert(now);
            t.done += 1;
            t.failed += usize::from(failed);
            t.becomes(State::Running)
        })
    }

    pub(crate) fn end(&mut self, name: &str, state: State, now: Instant) -> bool {
        self.target(name).is_some_and(|t| {
            t.ended.get_or_insert(now);
            t.waits.clear();
            t.long.clear();
            t.becomes(state)
        })
    }

    /// The worker was stopped and tells no more, so what had not ended is left to run again.
    pub(crate) fn halted(&mut self) {
        for t in self.targets.iter_mut().filter(|t| !t.state.ended()) {
            *t = Target::queued(t.plan.clone(), t.rung.take());
        }
    }

    /// The step starts, or it ended and `passed` or not. Targets that prepare apart run it once
    /// each. Then it runs until the last of them told its end, and is red from the first failure on.
    pub(crate) fn step(&mut self, name: &str, passed: Option<bool>, now: Instant) -> bool {
        let Some(step) = self.steps.iter_mut().find(|step| step.name == name) else {
            return false;
        };
        step.started.get_or_insert(now);
        step.running = match passed {
            None => step.running + 1,
            Some(_) => step.running.saturating_sub(1),
        };
        let state = match (step.state, passed) {
            (State::Failed, _) | (_, Some(false)) => State::Failed,
            _ if step.running == 0 => State::Passed,
            _ => State::Running,
        };
        if step.state != State::Failed {
            step.ended = (state != State::Running).then_some(now);
        }
        std::mem::replace(&mut step.state, state) != state
    }

    /// A command of the target, or of a step it needs, waits for room to start, for want of `why`.
    pub(crate) fn waits(&mut self, name: &str, why: &str) -> bool {
        self.queue = None;
        self.target(name).is_some_and(|t| {
            t.waits.push(why.to_owned());
            true
        })
    }

    /// One of the target's commands waits no more.
    pub(crate) fn waited(&mut self, name: &str) -> bool {
        self.target(name).is_some_and(|t| t.waits.pop().is_some())
    }

    /// Whether any target has started, so the run no longer waits for the queue.
    pub(crate) fn started(&self) -> bool {
        self.targets.iter().any(|t| t.started.is_some())
    }

    /// The time left of target `t`: none once it ended, else its usual time less the time spent.
    /// `None` is unknown: no history, or its usual time is over and it still runs. The pace of its
    /// cases is no help then, because it says nothing about the one that hangs.
    fn target_left(t: &Target, now: Instant) -> Option<Duration> {
        if t.state.ended() {
            return Some(Duration::ZERO);
        }
        let spent = t.started.map(|at| now.saturating_duration_since(at));
        time_left(t.plan.median?, spent.unwrap_or_default())
    }

    /// The milliseconds since the run's start, and the moment they stand for, so that a start is
    /// the same number however often it is asked for.
    fn clock(&self, now: Instant) -> (Instant, u64) {
        let spent = millis(now.saturating_duration_since(self.origin));
        (self.origin + Duration::from_millis(spent), spent)
    }

    /// The run's time left: its slowest lane, not the sum of every target. Unknown when any
    /// unfinished target's is, or that of a unit of a gate, whose usual time no plan knows.
    pub(crate) fn left(&self, now: Instant) -> Option<Duration> {
        let mut lefts = self.targets.iter().map(|t| Self::target_left(t, now));
        if self.serial {
            lefts.try_fold(Duration::ZERO, |sum, left| Some(sum + left?))
        } else {
            lefts.try_fold(Duration::ZERO, |most, left| Some(most.max(left?)))
        }
    }

    /// How long until the run may start, while it waits: the queue's estimate less the time since
    /// it was read. Unknown when the queue could not say, or the estimate has passed.
    pub(crate) fn queue_left(&self, now: Instant) -> Option<Duration> {
        let (wait, at) = self.queue.as_ref()?;
        let start = Duration::from_millis(wait.start_ms?);
        let since = now.saturating_duration_since(*at);
        if start.is_zero() {
            return Some(Duration::ZERO);
        }
        time_left(start, since)
    }

    /// The time until the run ends: any queue wait, then the work left.
    pub(crate) fn finish_in(&self, now: Instant) -> Option<Duration> {
        let queue = match &self.queue {
            Some(_) => self.queue_left(now)?,
            None => Duration::ZERO,
        };
        Some(queue + self.left(now)?)
    }

    pub(crate) fn wait(&self) -> Option<&QueueWait> {
        self.queue.as_ref().map(|(wait, _)| wait)
    }

    /// The run as other programs see it, with moments on the clock that read `now_ms` at `now`. A
    /// target that ended without starting answered from its stored pass. A step with no end is over
    /// once every target that needs it has ended.
    pub(crate) fn shown(&self, (now, now_ms): (Instant, u64)) -> Doing {
        let origin = now_ms.saturating_sub(millis(now.saturating_duration_since(self.origin)));
        let at = |t: Instant| origin + millis(t.saturating_duration_since(self.origin));
        let targets = self.targets.iter().map(|t| progress::Target {
            name: t.plan.name.clone(),
            rung: t.rung.clone(),
            state: t.state,
            started_ms: t.started.map(at),
            ended_ms: t.ended.map(at),
            filter: t.plan.filter.clone(),
            usual_ms: t.plan.median.map(millis),
            tests: t.plan.cases.and_then(|n| u64::try_from(n).ok()),
            waits: t.waits.last().cloned(),
            needs: t.plan.needs.clone(),
            late: Self::target_late(t, (now, now_ms)),
        });
        let wanted = |step: &Step| {
            let mut left = self.targets.iter().filter(|t| !t.state.ended());
            left.any(|t| t.plan.needs.contains(&step.name))
        };
        let steps = self.steps.iter().map(|step| progress::Step {
            name: step.name.clone(),
            state: match step.state {
                State::Queued | State::Running if !wanted(step) => State::NotRun,
                state => state,
            },
            started_ms: step.started.map(at),
            ended_ms: step.ended.map(at),
        });
        Doing {
            targets: targets.collect(),
            steps: steps.collect(),
        }
    }

    pub(crate) fn snapshot(&self, now: Instant) -> Snapshot {
        let clock = self.clock(now);
        let targets: Vec<TargetSnapshot> = self
            .targets
            .iter()
            .map(|t| TargetSnapshot {
                name: t.label(),
                unit: t.rung.is_some(),
                state: t.state,
                done: t.done,
                failed: t.failed,
                expected: t.plan.cases,
                spent_ms: t.started.map_or(0, |started| {
                    millis(t.ended.unwrap_or(now).saturating_duration_since(started))
                }),
                left_ms: Self::target_left(t, now).map(millis),
                waiting_for_build: t.builds > 0 && !t.state.ended(),
                waits: t.waits.last().cloned(),
                late: Self::target_late(t, clock),
            })
            .collect();
        // The numbers of a gate are those of its tests, as a run counts them.
        let counted = || targets.iter().filter(|t| !t.unit);
        Snapshot {
            spent_ms: clock.1,
            left_ms: self.left(now).map(millis),
            finish_ms: self.finish_in(now).map(millis),
            targets_total: counted().count(),
            targets_ended: counted().filter(|t| t.state.ended()).count(),
            cases: Cases {
                done: counted().map(|t| t.done).sum(),
                failed: counted().map(|t| t.failed).sum(),
                expected: counted().map(|t| t.expected).sum(),
            },
            queue: self.queue.as_ref().map(|(wait, _)| QueueSnapshot {
                wait: wait.clone(),
                start_ms: self.queue_left(now).map(millis),
            }),
            targets,
        }
    }
}

/// The model at one moment, as `--json`, the log and every view read it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Snapshot {
    pub spent_ms: u64,
    /// The work left: `None` is unknown, never 0.
    pub left_ms: Option<u64>,
    /// Any queue wait, then the work left.
    pub finish_ms: Option<u64>,
    pub targets_total: usize,
    pub targets_ended: usize,
    pub cases: Cases,
    pub queue: Option<QueueSnapshot>,
    pub targets: Vec<TargetSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Cases {
    pub done: usize,
    pub failed: usize,
    /// The cases the store's newest full runs judged, when every target has one.
    pub expected: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct QueueSnapshot {
    #[serde(flatten)]
    pub wait: QueueWait,
    /// When the run may start from now; the queue's estimate less the time since it was read.
    #[serde(rename = "starts_in_ms")]
    pub start_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct TargetSnapshot {
    /// As every view shows it: `web`, or `lint clippy` for a unit.
    pub name: String,
    /// A unit of a gate's lint, typecheck or check rung, which is no target of the tests.
    pub unit: bool,
    pub state: State,
    pub done: usize,
    pub failed: usize,
    pub expected: Option<usize>,
    pub spent_ms: u64,
    pub left_ms: Option<u64>,
    /// What the machine lacks, while a command of the target waits for room to start.
    pub waits: Option<String>,
    #[serde(skip)]
    pub waiting_for_build: bool,
    /// What of it has gone on far longer than it usually does, on the clock of `spent_ms`.
    pub late: Vec<Late>,
}

#[cfg(test)]
mod tests;
