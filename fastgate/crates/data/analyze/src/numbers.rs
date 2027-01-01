//! Sums that know what they lack, and the three numbers that every answer gives: the processor
//! time the targets used, the time from command to verdict, and how much of the granted threads
//! was used. A run can get more threads while it goes, or give some back, so its processor time is
//! held against the threads that it had at each moment.

use fastgate_analytics::commands::{Command, Phases, TargetCost};
use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};
use std::time::Duration;

/// Fewer values than this say nothing about what is usual.
pub const ENOUGH: usize = 3;

/// A sum of times or of bytes, and how many of its parts nobody measured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sum<T> {
    known: T,
    recorded: u64,
    unknown: u64,
}

pub type Time = Sum<Duration>;
pub type Bytes = Sum<u64>;

/// What can be added up.
pub trait Part: Copy + Default {
    /// What the number counts, as its name in JSON.
    const UNIT: &'static str;

    fn plus(self, other: Self) -> Self;
    fn number(self) -> u64;
}

impl Part for Duration {
    const UNIT: &'static str = "ms";

    fn plus(self, other: Self) -> Self {
        self.saturating_add(other)
    }

    fn number(self) -> u64 {
        millis(self)
    }
}

impl Part for u64 {
    const UNIT: &'static str = "bytes";

    fn plus(self, other: Self) -> Self {
        self.saturating_add(other)
    }

    fn number(self) -> u64 {
        self
    }
}

impl<T: Part> Sum<T> {
    pub fn add(&mut self, part: Option<T>) {
        match part {
            Some(part) => {
                self.known = self.known.plus(part);
                self.recorded += 1;
            }
            None => self.unknown += 1,
        }
    }

    pub fn of(parts: impl IntoIterator<Item = Option<T>>) -> Self {
        let mut sum = Self::default();
        parts.into_iter().for_each(|part| sum.add(part));
        sum
    }

    /// What the known parts add up to. `None` when there are parts and not one is known.
    pub fn total(&self) -> Option<T> {
        (self.recorded > 0 || self.unknown == 0).then_some(self.known)
    }

    /// The same when at least half of the parts are known. A sum of fewer tells how much was
    /// recorded, and a reader would take it for how much there was.
    pub fn mostly(&self) -> Option<T> {
        self.total().filter(|_| self.recorded >= self.unknown)
    }

    /// The sum when it lacks nothing.
    pub fn whole(&self) -> Option<T> {
        (self.unknown == 0).then_some(self.known)
    }

    /// How many parts are known.
    pub fn recorded(&self) -> u64 {
        self.recorded
    }

    /// How many parts are unknown.
    pub fn unknown(&self) -> u64 {
        self.unknown
    }
}

/// `{"ms": 1200, "recorded": 3, "unknown": 0}`, with null for the time when no part of it is
/// known, and `bytes` in place of `ms` for bytes.
impl<T: Part> Serialize for Sum<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("Sum", 3)?;
        object.serialize_field(T::UNIT, &self.total().map(T::number))?;
        object.serialize_field("recorded", &self.recorded)?;
        object.serialize_field("unknown", &self.unknown)?;
        object.end()
    }
}

pub(crate) fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

/// The three numbers of some runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Cost {
    /// The processor time of their targets.
    pub core: Time,
    /// From each command to its verdict. Runs side by side each count.
    pub wall: Time,
    /// The threads each run was granted, each number for as long as the run had it.
    pub held: Time,
    /// How much of the held threads the targets used, of the runs that know both numbers.
    pub utilisation: Option<f64>,
    #[serde(skip)]
    pub container_service: bool,
}

impl Cost {
    pub fn of<'a>(runs: impl IntoIterator<Item = &'a Command>) -> Self {
        let mut cost = Self::default();
        let (mut used, mut of) = (Duration::ZERO, Duration::ZERO);
        for run in runs {
            let (core, held) = (core_of(run), run.thread_time());
            cost.container_service |= run.widths.as_ref().is_some_and(|w| w.container_service);
            cost.wall.add(Some(run.whole));
            cost.held.add(held);
            run.targets.iter().for_each(|t| cost.core.add(core_time(t)));
            if let Some((core, held)) = core.whole().zip(held) {
                used = used.saturating_add(core);
                of = of.saturating_add(held);
            }
        }
        cost.utilisation = share(used, of);
        cost
    }
}

/// `part` of `whole`. `None` for a part of nothing.
pub fn share(part: Duration, whole: Duration) -> Option<f64> {
    (!whole.is_zero()).then(|| part.as_secs_f64() / whole.as_secs_f64())
}

/// The processor time a target used. One that never started used none.
pub(crate) fn core_time(target: &TargetCost) -> Option<Duration> {
    match &target.cpu {
        Ok(busy) => Some(busy.cpu),
        Err(_) => target.wall.is_zero().then_some(Duration::ZERO),
    }
}

/// The bytes a target wrote. One that never started wrote none.
pub(crate) fn written(target: &TargetCost) -> Option<u64> {
    match &target.writes {
        Ok((bytes, _)) => Some(*bytes),
        Err(_) => target.wall.is_zero().then_some(0),
    }
}

pub(crate) fn core_of(run: &Command) -> Time {
    Time::of(run.targets.iter().map(core_time))
}

/// The threads of one run, on average over its time past the wait in line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Threads {
    /// Those that its targets kept busy.
    pub used: Option<f64>,
    /// Those that it was allowed. `None` too when it did not say how many it had at each moment.
    pub allowed: Option<f64>,
}

impl Threads {
    pub fn of(run: &Command) -> Self {
        let granted = run.grant_threads.is_some();
        let average = |time: Option<Duration>| {
            let (time, past_wait) = time.filter(|_| granted).zip(run.past_wait())?;
            share(time, past_wait)
        };
        Self {
            used: average(core_of(run).whole()),
            allowed: average(run.thread_time()),
        }
    }
}

/// One part of the time from command to verdict.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stage {
    /// `waited`, `ready`, `built`, `tested` or `finished`, as the store names them, or `unknown`
    /// for the whole time of the runs that did not say.
    pub stage: &'static str,
    pub time: Time,
    /// Of the whole time.
    pub share: Option<f64>,
}

/// Where the whole time of these runs went, in the order it went there. The parts add up to it.
pub fn stages<'a>(runs: impl IntoIterator<Item = &'a Command>) -> Vec<Stage> {
    let names = ["waited", "ready", "built", "tested", "finished", "unknown"];
    let mut times = [Time::default(); 6];
    let mut whole = Duration::ZERO;
    for run in runs {
        whole = whole.saturating_add(run.whole);
        let told = match &run.parts {
            Ok(p) => [p.waited, p.ready, p.built, p.tested, p.finished].map(Some),
            Err(_) => {
                times[5].add(Some(run.whole));
                [None; 5]
            }
        };
        let stages = times.iter_mut().zip(told);
        stages.for_each(|(time, part)| time.add(part));
    }
    let told = |(stage, time): (&'static str, Time)| Stage {
        stage,
        share: time.total().and_then(|time| share(time, whole)),
        time,
    };
    let known = |(stage, time): &(&str, Time)| *stage != "unknown" || time.recorded > 0;
    names
        .into_iter()
        .zip(times)
        .filter(known)
        .map(told)
        .collect()
}

/// The middle value by nearest rank. `None` below [`ENOUGH`] values.
pub fn middle(mut values: Vec<Duration>) -> Option<Duration> {
    if values.len() < ENOUGH {
        return None;
    }
    values.sort_unstable();
    middle_at(values.len()).map(|at| values[at])
}

/// Where the middle of so many sorted values is, by nearest rank. `None` for no value.
pub(crate) fn middle_at(values: usize) -> Option<usize> {
    Some(values.checked_sub(1)? / 2)
}

/// How long a target waited for others and ran nothing itself. `None`: nobody recorded it.
pub(crate) fn waited(target: &TargetCost) -> Option<Duration> {
    match target.wall.is_zero() {
        true => Some(Duration::ZERO),
        false => target.waits.others,
    }
}

/// How long a target took without what is known of its waits for others.
pub(crate) fn own_time(target: &TargetCost) -> Duration {
    target
        .wall
        .saturating_sub(waited(target).unwrap_or_default())
}

/// All that is known of a target's waits: for the lock of another command's build, and for others
/// of its run. A run that did not record those still shows its wait for a build that served several
/// of its targets.
pub(crate) fn known_waits(target: &TargetCost) -> Option<Duration> {
    let lock = phase(target, |p| p.lock_wait)?;
    let others = waited(target).or_else(|| build_wait(target))?;
    Some(lock.saturating_add(others))
}

/// How long a target waited for a build that served several targets of its run: each of them waits
/// for it, and only the first one says how long it took. `None`: not known.
pub(crate) fn build_wait(target: &TargetCost) -> Option<Duration> {
    let Ok(phases) = &target.phases else {
        return target.wall.is_zero().then_some(Duration::ZERO);
    };
    let shared = phases.build.is_none() && phases.test.is_some() && phases.lock_wait.is_some();
    match target.span {
        Some((start, end)) if shared => Some(target.wall.saturating_sub(end.saturating_sub(start))),
        None if shared => None,
        _ => Some(Duration::ZERO),
    }
}

/// The time a target spent in one of its phases: zero for a phase it did not have, or that it never
/// came to. `None`: not known.
pub(crate) fn phase(
    target: &TargetCost,
    phase: impl Fn(&Phases) -> Option<Duration>,
) -> Option<Duration> {
    match &target.phases {
        Ok(phases) if phases.build.is_some() || phases.test.is_some() => {
            Some(phase(phases).unwrap_or_default())
        }
        _ => target.wall.is_zero().then_some(Duration::ZERO),
    }
}
