//! What stands in one row of the table.

use crate::app::opened::{OpenTarget, Spot};
use crate::fmt::{self, UNKNOWN};
use crate::model::runs::run_written;
use crate::model::spent::{self, Own, Spent, before, own, started};
use crate::model::sum::Ratio;
use crate::pages::opened::timebox::Drawn;
use crate::pages::opened::{facts, words};
use crate::pages::ran;
use crate::theme::{Activity, Phase, Role, Theme};
use fastgate_base::wait_for::WaitFor;
use fastgate_status::{CommandRun, TargetCost, outcome};
use ratatui::text::Span;

/// Times under this are not worth a word.
const WORTH_MS: u64 = 1_000;

/// The numbers of a row: the busy threads, the four activities, the whole time, the memory and
/// what was written.
pub(super) const NUMBERS: usize = 8;

/// One number of the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Told {
    /// It was measured, and there was none of it.
    None,
    /// Nobody recorded it.
    Unknown,
    Is(String),
}

impl Told {
    fn time(ms: Option<u64>) -> Self {
        match ms {
            None => Self::Unknown,
            Some(0) => Self::None,
            Some(ms) => Self::Is(fmt::took(ms)),
        }
    }

    fn bytes(bytes: Option<u64>, says: fn(u64) -> String) -> Self {
        bytes.map_or(Self::Unknown, |n| Self::Is(says(n)))
    }

    fn threads(ratio: Ratio) -> Self {
        match ratio.cell(threads) {
            _ if ratio == Ratio::Exact(0.0) => Self::None,
            None => Self::Unknown,
            Some(text) => Self::Is(text),
        }
    }

    pub(super) fn span(self, t: &Theme) -> Span<'static> {
        match self {
            Self::None => t.span(Role::Dim, "—"),
            Self::Unknown => t.span(Role::Dim, UNKNOWN),
            Self::Is(text) => Span::raw(text),
        }
    }
}

/// `0.0` would read as none.
fn threads(n: f64) -> String {
    match n < 0.05 {
        true => "<0.1".to_owned(),
        false => fmt::threads(n),
    }
}

/// `average`: the memory is the average of each, not the most that it took.
pub(super) fn numbers(drawn: &Drawn<'_>, spot: Spot, average: bool) -> [Told; NUMBERS] {
    match spot {
        Spot::Whole => of_run(drawn, average),
        Spot::Target(at) => match drawn.targets[at].cost.filter(|cost| started(cost)) {
            Some(cost) => {
                let busy = spent::busy(cost).map_or(Ratio::Unknown, Ratio::Exact);
                let memory = match average {
                    true => cost.average_bytes,
                    false => cost.peak_bytes,
                };
                let written = cost.writes.read().map(|w| w.bytes);
                row(
                    busy,
                    &Spent::target(cost),
                    Told::bytes(memory, fmt::gib),
                    Told::bytes(written, fmt::disk),
                )
            }
            None => std::array::from_fn(|_| Told::None),
        },
    }
}

fn of_run(drawn: &Drawn<'_>, average: bool) -> [Told; NUMBERS] {
    let run = drawn.run;
    let spent = Spent::run(run);
    if !drawn.targets.iter().any(|t| t.cost.is_some_and(started)) {
        return row(Ratio::Exact(0.0), &spent, Told::None, Told::None);
    }
    let memory = match average {
        true => ran::average(run),
        false => facts::peak(run).map(|(bytes, _)| bytes),
    };
    let written = run_written(run);
    let written = match written.unknown() {
        true => Told::Unknown,
        false => Told::Is(written.show(fmt::disk)),
    };
    let memory = Told::bytes(memory, fmt::gib);
    row(spent::busy_run(run), &spent, memory, written)
}

fn row(busy: Ratio, spent: &Spent, memory: Told, written: Told) -> [Told; NUMBERS] {
    let [wait, build, test, others] = Activity::ALL.map(|on| Told::time(spent.on(on)));
    let whole = Told::time(Some(spent.whole));
    let busy = Told::threads(busy);
    [busy, wait, build, test, others, whole, memory, written]
}

/// What a person should know of the run beside its numbers, from the whole of it to the least:
/// what it waited for, and what its other time was.
pub(super) fn notes_of_run(run: &CommandRun) -> Vec<String> {
    let parts = run.parts.read().copied().unwrap_or_default();
    let waited = words::held_by(run).filter(|_| parts.waited_ms > 0);
    let waited = waited.map(|what| format!("waited {what}"));
    let took = |phase: Phase| {
        let ms = phase.of(&parts);
        (ms > 0).then(|| format!("{} {}", phase.words(), fmt::took(ms)))
    };
    let all = [waited.clone(), took(Phase::Ready), took(Phase::Finished)];
    let all: Vec<String> = all.into_iter().flatten().collect();
    let whole = (!all.is_empty()).then(|| all.join(", "));
    whole.into_iter().chain(waited).collect()
}

/// What a person should know of a target beside its numbers, the most telling thing only, in more
/// words and in fewer. The mouse over its row says all of it.
pub(super) fn note(run: &CommandRun, target: &OpenTarget<'_>) -> Option<(Role, Vec<String>)> {
    let Some(cost) = target.cost.filter(|cost| started(cost)) else {
        return Some((Role::Dim, vec!["it never started".into()]));
    };
    if own(cost) == Own::Unknown {
        let text = match cost.status.as_str() {
            outcome::INTERRUPTED => "it was stopped, its parts are unknown",
            _ => "its build and test times are unknown",
        };
        return Some((Role::Dim, vec![text.into()]));
    }
    let idle = cost.cpu.read().and_then(|cpu| cpu.waiting_ms).unwrap_or(0);
    let (role, text, ms) = held(run, cost)
        // A target that waits uses no processor, so a wait that is most of the idle time says why.
        .filter(|(_, _, ms)| ms.saturating_mul(2) >= idle)
        .unwrap_or_else(|| {
            let text = format!("used no processor for {}", fmt::took(idle));
            (Role::Warn, vec![text], idle)
        });
    let noted = match queued(cost).filter(|(_, longer)| *longer > ms) {
        Some((why, ms)) => (Role::Dim, vec![waited(ms, why.text())], ms),
        None => (role, text, ms),
    };
    (noted.2 >= WORTH_MS).then_some((noted.0, noted.1))
}

fn waited(ms: u64, what: &str) -> String {
    format!("waited {} {what}", fmt::took(ms))
}

/// Its wait in the line of its own run, before its time began, and what for. The run's setup comes
/// before every target of it.
fn queued(cost: &TargetCost) -> Option<(WaitFor, u64)> {
    let why = WaitFor::of(cost.held.queued_for.as_deref()?)?;
    let ms = cost.held.queued_ms?;
    (why != WaitFor::Setup).then_some((why, ms))
}

/// The longest of its waits inside its time: for the build that another target of the run made for
/// both, for the lock that a build of another command held, and for room to start a command.
fn held(run: &CommandRun, cost: &TargetCost) -> Option<(Role, Vec<String>, u64)> {
    let (phase, before) = before(cost);
    let shared = if phase == Phase::Waited { before } else { 0 };
    let lock = cost.phases.read().and_then(|p| p.lock_wait_ms).unwrap_or(0);
    let room = cost.held.room_ms.unwrap_or(0);
    let few = |why: WaitFor, ms| vec![waited(ms, why.text())];
    match shared.max(lock).max(room) {
        0 => None,
        ms if ms == shared => {
            let mut texts = few(WaitFor::SharedBuild, ms);
            if let Some((build, ms)) = ran::waited(run, &cost.target) {
                let what = format!("for the build that {} made", build.made_by);
                texts.insert(0, waited(ms, &what));
            }
            Some((Role::Dim, texts, ms))
        }
        ms if ms == lock => Some((Role::Warn, few(WaitFor::Build, ms), ms)),
        ms => Some((Role::Warn, few(WaitFor::Room, ms), ms)),
    }
}
