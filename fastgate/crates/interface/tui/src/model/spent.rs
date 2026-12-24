//! What a target's time went into, and a whole run's: the four activities that a table has a
//! column for. The bars of a time line follow the same rules, so a bar and its row agree.

use crate::fmt::share_out;
use crate::model::sum::{Ratio, Sum, ratio};
use crate::theme::{Activity, Phase};
use fastgate_status::{CommandRun, TargetCost, outcome};

/// Not so for what was still to come when its run ended.
pub(crate) fn started(cost: &TargetCost) -> bool {
    cost.status != outcome::NOT_RUN || cost.wall_ms > 0
}

/// The part of its time before its first own build or test, and what it did then. One build can
/// serve several targets: all of them wait for it, and only the first says how long it took.
pub(crate) fn before(cost: &TargetCost) -> (Phase, u64) {
    let own = cost
        .end_ms
        .zip(cost.start_ms)
        .map(|(e, s)| e.saturating_sub(s));
    let ms = own.map_or(0, |own| cost.wall_ms.saturating_sub(own));
    let shared = cost
        .phases
        .read()
        .is_some_and(|p| p.build_ms.is_none() && p.test_ms.is_some() && p.lock_wait_ms.is_some());
    (if shared { Phase::Waited } else { Phase::Ready }, ms)
}

/// What a target did in the time that was its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Own {
    /// All of it counts as testing: that of a lint or a type check, and that of a plain command,
    /// which names no part of its time.
    Tested,
    /// Sums, in milliseconds. Tests can run while the build goes on, so they can be more than the
    /// time there was.
    Timed {
        built: u64,
        tested: u64,
    },
    Unknown,
}

pub(crate) fn own(cost: &TargetCost) -> Own {
    if cost.kind != "test" {
        return Own::Tested;
    }
    match cost.phases.read().map(|p| (p.build_ms, p.test_ms)) {
        None => Own::Unknown,
        Some((None, None)) => Own::Tested,
        Some((built, tested)) => Own::Timed {
            built: built.unwrap_or(0),
            tested: tested.unwrap_or(0),
        },
    }
}

/// A time, and what it went into. The four parts add up to the whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Spent {
    pub(crate) whole: u64,
    /// In the order of [`Activity::ALL`]. `None`: nobody recorded them.
    parts: Option<[u64; 4]>,
}

impl Spent {
    /// `None`: not recorded, which is never a 0.
    pub(crate) fn on(&self, activity: Activity) -> Option<u64> {
        let at = Activity::ALL.iter().position(|a| *a == activity)?;
        Some(self.parts?[at])
    }

    /// `wait` of the whole, then the build and the tests, which get at most `room` together and
    /// share it by their lengths when they are more. What is left went into something else.
    fn split(whole: u64, wait: u64, room: u64, [built, tested]: [u64; 2]) -> Self {
        let wait = wait.min(whole);
        let room = room.min(whole - wait);
        let (built, tested) = match built.saturating_add(tested) > room {
            true => {
                let shared = share_out(&[built, tested], room);
                (shared[0], shared[1])
            }
            false => (built, tested),
        };
        let others = whole - wait - built - tested;
        Self {
            whole,
            parts: Some([wait, built, tested, others]),
        }
    }

    pub(crate) fn target(cost: &TargetCost) -> Self {
        let whole = cost.wall_ms;
        let (phase, before) = before(cost);
        let wait = if phase == Phase::Waited { before } else { 0 };
        let room = whole.saturating_sub(before);
        match own(cost) {
            Own::Unknown => Self { whole, parts: None },
            Own::Tested => Self::split(whole, wait, room, [0, room]),
            Own::Timed { built, tested } => Self::split(whole, wait, room, [built, tested]),
        }
    }

    /// The run on its own clock, where each moment counts once: as building while anything
    /// builds, as testing while only tests run.
    pub(crate) fn run(run: &CommandRun) -> Self {
        let whole = run.whole_ms;
        match run.parts.read() {
            None => Self { whole, parts: None },
            Some(p) => Self::split(whole, p.waited_ms, whole, [p.built_ms, p.tested_ms]),
        }
    }
}

/// The threads a target kept busy on average. `None`: not measured.
pub(crate) fn busy(cost: &TargetCost) -> Option<f64> {
    let cpu = cost.cpu.read().filter(|_| cost.wall_ms > 0)?;
    Some(cpu.cpu_ms as f64 / cost.wall_ms as f64)
}

/// The processor time of each target of a run that started. The others used none.
pub(crate) fn processor(run: &CommandRun) -> impl Iterator<Item = Option<u64>> {
    let started = run.targets.iter().filter(|cost| started(cost));
    started.map(|cost| cost.cpu.read().map(|cpu| cpu.cpu_ms))
}

/// The time in which a run held its threads and used them: it built or tested.
pub(crate) fn worked(run: &CommandRun) -> Option<u64> {
    run.parts.read().map(|p| p.built_ms + p.tested_ms)
}

/// The threads a run kept busy on average while it built and tested. Its wait and fastgate's own
/// time before and after are left out, because no target had threads then.
pub(crate) fn busy_run(run: &CommandRun) -> Ratio {
    let mut cpu = Sum::default();
    processor(run).for_each(|ms| cpu.add_all(ms, 1));
    match worked(run).filter(|_| !run.targets.is_empty()) {
        Some(worked) => ratio(&cpu, &Sum::exactly(worked)),
        None => Ratio::Unknown,
    }
}

#[cfg(test)]
mod tests;
