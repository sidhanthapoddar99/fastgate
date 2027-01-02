//! Whether the same tests take much longer with the fastgate of a run than with the one before it. A
//! file that the project changed, other programs and fewer threads explain a longer time too, so only
//! runs in which nobody can find one of them are held against each other.

use super::judge::{FEW, Side};
use super::like::{RunKey, TargetKey, is_whole_and_green, ms};
use crate::numbers::{ENOUGH, Threads, phase};
use fastgate_analytics::commands::{Command, Proof, TargetCost};
use fastgate_base::version::parse_semver;
use std::time::Duration;

/// The tests of a target take at least half as long again,
const TIMES: f64 = 1.5;
/// and they and the whole run take at least ten seconds longer.
const LONGER_MS: f64 = 10_000.0;
/// On fewer threads than this part of those before, a longer time is no surprise.
const THREADS: f64 = 0.9;

/// What the runs of one fastgate took. Each number is the middle one of them.
#[derive(Debug, Clone, PartialEq)]
pub struct OfFastgate {
    pub fastgate: String,
    pub runs: usize,
    /// The tests of the target that got slower the most, without its build.
    pub tests: Duration,
    /// The run without its wait in line.
    pub whole: Duration,
    /// The threads that the run was allowed, on average over its time.
    pub threads: f64,
}

/// The same tests with two versions, where they take much longer with the newer one.
#[derive(Debug, Clone, PartialEq)]
pub struct SlowerUpdate {
    pub before: OfFastgate,
    pub now: OfFastgate,
}

/// What takes much longer with the fastgate of `now` than with the one before. `same_work` are
/// earlier runs of this computer whose tests worked on the same files as those of `now`, the newest
/// first. `None` too when too few of them are alike: [`FEW`] with the version before, and [`ENOUGH`]
/// with this one.
pub fn slower_since_update(now: &Command, same_work: &[Command]) -> Option<SlowerUpdate> {
    let key = RunKey::of(now)?;
    let alike = |run: &&Command| was_alone(run) && RunKey::of(run).as_ref() == Some(&key);
    let runs = std::iter::once(now).chain(same_work).filter(alike);
    let (is, others): (Vec<_>, Vec<_>) = runs.partition(|run| run.fastgate == now.fastgate);
    let was = others.first()?.fastgate.as_str();
    if !alike(&now) || parse_semver(was)? >= parse_semver(&now.fastgate)? {
        return None;
    }
    let was: Vec<_> = (others.into_iter())
        .filter(|run| run.fastgate == was)
        .collect();
    let (was, is) = (Runs::of(was, FEW)?, Runs::of(is, ENOUGH)?);
    longer(&was.whole, &is.whole)?;
    if is.threads < was.threads * THREADS {
        return None;
    }
    let tests = now
        .targets
        .iter()
        .filter(|target| target.kind == Proof::TEST);
    let slower = tests.filter_map(|target| {
        let target = TargetKey::of(now, target);
        let (before, after) = (was.tests(&target)?, is.tests(&target)?);
        let more = longer(&before, &after)?;
        let (before, after) = (before.middle?, after.middle?);
        (after >= before * TIMES).then_some((more, before, after))
    });
    let (_, before, after) = slower.max_by(|a, b| a.0.total_cmp(&b.0))?;
    Some(SlowerUpdate {
        before: was.told(before)?,
        now: is.told(after)?,
    })
}

/// Whether the run was green and nothing but itself was at work on the computer.
fn was_alone(run: &Command) -> bool {
    let alone = || {
        let widths = run.widths.as_ref()?;
        let (_, most) = widths.least_and_most()?;
        Some(widths.beside_nobody(most))
    };
    run.exit == 0 && alone().unwrap_or(false)
}

/// The runs of one version that are alike.
struct Runs<'a> {
    runs: Vec<&'a Command>,
    whole: Side,
    threads: f64,
}

impl<'a> Runs<'a> {
    /// `None` for fewer than `least`, and when one of them does not know a number.
    fn of(runs: Vec<&'a Command>, least: usize) -> Option<Self> {
        let whole = Side::of(runs.iter().map(|run| run.past_wait().map(ms)));
        let threads = Side::of(runs.iter().map(|run| Threads::of(run).allowed));
        let known = runs.len() >= least && whole.unknown + threads.unknown == 0;
        Some(Self {
            threads: threads.middle.filter(|_| known)?,
            whole,
            runs,
        })
    }

    /// How long the tests of a target took. `None` when one of the runs does not say so.
    fn tests(&self, target: &TargetKey) -> Option<Side> {
        let of = |run: &&Command| {
            let is_it =
                |t: &&TargetCost| TargetKey::of(run, t) == *target && is_whole_and_green(run, t);
            let ran = run.targets.iter().find(is_it)?;
            phase(ran, |phases| phases.test).map(ms)
        };
        let side = Side::of(self.runs.iter().map(of));
        (side.unknown == 0).then_some(side)
    }

    fn told(&self, tests_ms: f64) -> Option<OfFastgate> {
        let time = |ms: f64| Duration::from_secs_f64(ms / 1000.0);
        Some(OfFastgate {
            fastgate: self.runs.first()?.fastgate.clone(),
            runs: self.runs.len(),
            tests: time(tests_ms),
            whole: time(self.whole.middle?),
            threads: self.threads,
        })
    }
}

/// How many milliseconds the middle after is above the one before, when that is long and no spread of
/// the runs of one side explains it.
fn longer(before: &Side, after: &Side) -> Option<f64> {
    let (was, is) = (before.middle?, after.middle?);
    let clear = !before.holds(is) && !after.holds(was);
    (clear && is - was >= LONGER_MS).then_some(is - was)
}
