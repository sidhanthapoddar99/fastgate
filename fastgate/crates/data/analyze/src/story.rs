//! Everything about one run: what it was, where its time went, what set its end, how it compares
//! with its usual, what failed, and what came next. `history` is every kept command of its project
//! and `beside` the commands of every project that can have held it up, so all of it comes from the
//! records and none of it from a log.

mod behind;
mod end;
mod failure;
mod usual;

pub use behind::{Behind, Holder, held_up_in};
pub use end::{Before, End, Step};
pub(crate) use end::{alone_at_the_end, from_first_to_last};
pub use failure::Failure;
pub(crate) use failure::known_key;
pub(crate) use usual::LAST;
pub use usual::{Difference, Usual};

use crate::numbers::{self, Cost, Stage, Threads, core_time, millis, stages};
use crate::summary::RunRow;
use fastgate_analytics::commands::{Cases, Command, TargetCost, UnitCost, WhyRan};
use fastgate_analytics::outcome;
use fastgate_base::starter::Starter;
use fastgate_base::written::Written;
use serde::Serialize;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Story {
    pub about: About,
    pub cost: Cost,
    /// What its checks wrote, and what caching kept off the SSD.
    pub written: Written,
    pub stages: Vec<Stage>,
    /// `None` when it hardly waited in line, or nobody knows.
    pub behind: Option<Behind>,
    pub grant: Grant,
    /// `None` when no target ran, or when nobody knows when they started and ended.
    pub end: Option<End>,
    /// Those that ran, in the order they started.
    pub targets: Vec<Ran>,
    pub reused: Vec<Pass>,
    /// Those of a gate's lint, typecheck and check, in the order of their steps' names.
    pub units: Vec<Unit>,
    /// `None` below three earlier green runs of the same command.
    pub usual: Option<Usual>,
    /// Each cause once.
    pub failures: Vec<Failure>,
    /// `None` when nobody knows its worktree.
    pub later: Option<Later>,
}

/// What it was and how it ended.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct About {
    #[serde(flatten)]
    pub run: RunRow,
    pub exit: u8,
    pub ended_ms: i64,
    /// `None` in an export that hides it.
    pub worktree: Option<String>,
    pub commit: Option<String>,
    /// How many uncommitted files it had, zero for a clean checkout. `None` when nobody knows.
    pub uncommitted: Option<u32>,
    pub fastgate: String,
    pub started_by: Starter,
    /// What it waited for the longest: the queue's word and its sentence.
    pub wait_kind: Option<String>,
    pub wait_reason: Option<String>,
    /// That files or the compiler changed while it ran.
    pub edited: Option<String>,
}

/// What it was given, and what its targets took of it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Grant {
    /// Those that it started on.
    pub threads: Option<u32>,
    /// How many threads were busy on average from its grant to its end.
    pub threads_used: Option<f64>,
    /// How many it was allowed on average over the same time. `None` when nobody knows how they
    /// changed.
    pub threads_allowed: Option<f64>,
    pub memory_bytes: Option<u64>,
    /// The most that one target took at once. What they took together is not measured.
    pub peak_bytes: Option<u64>,
    pub peak_target: Option<String>,
}

/// A target that ran.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Ran {
    pub target: String,
    pub kind: String,
    pub status: String,
    /// From the command's start to its first own build or test.
    pub start_ms: Option<u64>,
    /// All its time, with what it waited before that.
    pub time_ms: u64,
    pub built_ms: Option<u64>,
    pub tested_ms: Option<u64>,
    /// All that is known of its waits.
    pub waited_ms: Option<u64>,
    /// For others of the run, while it ran nothing itself. Unknown in a run of an older fastgate.
    pub others_wait_ms: Option<u64>,
    /// For the build of another command.
    pub lock_wait_ms: Option<u64>,
    /// For a build that served it too, in the time of another target of the run.
    pub build_wait_ms: Option<u64>,
    pub core_ms: Option<u64>,
    /// How many threads were busy on average while it ran.
    pub threads_used: Option<f64>,
    pub peak_bytes: Option<u64>,
    pub passed: Option<u32>,
    pub failed: Option<u32>,
    pub skipped: Option<u32>,
    pub not_run: Option<u32>,
    /// Why no earlier pass answered for it. `None`: not recorded.
    pub why_ran: Option<WhyRan>,
}

/// A target whose earlier pass stood in for a run of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pass {
    pub target: String,
    /// The run that earned the pass, by its internal ID, and by its short ID while it is kept.
    pub origin: String,
    pub origin_short_id: Option<String>,
    /// How long the target ran there.
    pub saved_ms: Option<u64>,
}

/// One unit of a gate's step, such as one linter in one folder.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Unit {
    /// `lint`, `typecheck` or `check`.
    pub step: String,
    pub unit: String,
    pub status: String,
    /// Whether an earlier pass answered it.
    pub reused: bool,
    /// How long it ran, or for a reused one how long it took when a kept gate last ran it green.
    pub time_ms: Option<u64>,
    /// Why no earlier pass answered for it. `None`: not recorded.
    pub why_ran: Option<WhyRan>,
}

/// What came after it in its worktree.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Later {
    /// The next run of the same command.
    pub next: Option<RunRow>,
    /// The first one of them that was green, when the next was not.
    pub green: Option<RunRow>,
}

/// The story of `run`, with `history`, the commands of its project, oldest first, and `beside`, those
/// of every project that started [`held_up_in`] the time that counts for it.
pub fn story(run: &Command, history: &[Command], beside: &[Command]) -> Story {
    let earlier: Vec<&Command> = (history.iter())
        .filter(|other| (other.started_ms, &other.id) < (run.started_ms, &run.id))
        .collect();
    Story {
        about: about(run),
        cost: Cost::of([run]),
        written: run.written(),
        stages: stages([run]),
        behind: behind::behind(run, beside),
        grant: grant(run),
        end: end::of(run),
        targets: run.targets.iter().map(|t| ran(run, t)).collect(),
        reused: reused(run, &earlier),
        units: run.units.iter().map(|u| unit(run, u)).collect(),
        usual: usual::of(run, &earlier),
        failures: failure::all(run, &earlier),
        later: (!run.worktree.is_empty()).then(|| later(run, history)),
    }
}

pub(crate) fn about(run: &Command) -> About {
    let whole = i64::try_from(run.whole.as_millis()).unwrap_or(i64::MAX);
    About {
        run: RunRow::of(run),
        exit: run.exit,
        ended_ms: run.started_ms.saturating_add(whole),
        worktree: Some(run.worktree.clone()).filter(|path| !path.is_empty()),
        commit: run.commit.clone(),
        uncommitted: run.uncommitted,
        fastgate: run.fastgate.clone(),
        started_by: run.started_by.clone(),
        wait_kind: run.wait_kind.clone(),
        wait_reason: run.wait_reason.clone(),
        edited: run.edited.clone(),
    }
}

pub(crate) fn grant(run: &Command) -> Grant {
    let peak = run
        .targets
        .iter()
        .filter_map(|t| Some((t.peak_bytes?, &t.target)));
    let peak = peak.max();
    let threads = Threads::of(run);
    Grant {
        threads: run.grant_threads,
        threads_used: threads.used,
        threads_allowed: threads.allowed,
        memory_bytes: run.grant_bytes,
        peak_bytes: peak.map(|(bytes, _)| bytes),
        peak_target: peak.map(|(_, target)| target.clone()),
    }
}

fn ran(run: &Command, t: &TargetCost) -> Ran {
    let ms = |time: Option<Duration>| time.map(millis);
    let core = core_time(t);
    let count = |of: fn(&Cases) -> u32| t.cases.as_ref().map(of);
    Ran {
        target: t.target.clone(),
        kind: t.kind.clone(),
        status: t.status.clone(),
        start_ms: t.span.map(|(start, _)| millis(start)),
        time_ms: millis(t.wall),
        built_ms: ms(numbers::phase(t, |p| p.build)),
        tested_ms: ms(numbers::phase(t, |p| p.test)),
        waited_ms: ms(numbers::known_waits(t)),
        others_wait_ms: ms(numbers::waited(t)),
        lock_wait_ms: ms(numbers::phase(t, |p| p.lock_wait)),
        build_wait_ms: ms(numbers::build_wait(t)),
        core_ms: ms(core),
        threads_used: core.and_then(|core| numbers::share(core, t.wall)),
        peak_bytes: t.peak_bytes,
        passed: count(|c| c.passed),
        failed: count(|c| c.failed),
        skipped: count(|c| c.skipped),
        not_run: count(|c| c.not_run),
        why_ran: run.why_ran(t),
    }
}

fn unit(run: &Command, unit: &UnitCost) -> Unit {
    Unit {
        step: unit.step.clone(),
        unit: unit.unit.clone(),
        status: unit.status.clone(),
        reused: unit.reused,
        time_ms: unit.time.map(millis),
        why_ran: run.why_unit_ran(unit),
    }
}

fn reused(run: &Command, earlier: &[&Command]) -> Vec<Pass> {
    let short = |origin: &str| {
        let found = earlier.iter().rev().find(|other| other.id == origin)?;
        found.short_id.clone()
    };
    let pass = |pass: &fastgate_analytics::commands::Reused| Pass {
        target: pass.target.clone(),
        origin: pass.origin.clone(),
        origin_short_id: short(&pass.origin),
        saved_ms: pass.saved.map(millis),
    };
    run.reused.iter().map(pass).collect()
}

/// Whether both were asked for in the same words. A run whose words are not kept is like no other.
fn same_command(a: &Command, b: &Command) -> bool {
    a.args.is_some() && (&a.project, &a.command, &a.args) == (&b.project, &b.command, &b.args)
}

fn later(run: &Command, history: &[Command]) -> Later {
    let mut after = history
        .iter()
        .filter(|other| (other.started_ms, &other.id) > (run.started_ms, &run.id))
        .filter(|other| other.worktree == run.worktree && same_command(run, other));
    let next = after.next();
    let green = |other: &&Command| other.result() == outcome::PASSED;
    let first_green = match next {
        Some(next) if !green(&next) => after.find(green),
        _ => None,
    };
    Later {
        next: next.map(RunRow::of),
        green: first_green.map(RunRow::of),
    }
}
