//! Where a run's time went, for the mouse over the bar of its five parts.

use crate::fmt;
use crate::pages::said::Tip;
use crate::say;
use crate::theme::Phase;
use fastgate_status::{CommandParts, CommandRun};

/// What the time of a part went into.
fn means(phase: Phase) -> &'static str {
    match phase {
        Phase::Waited => "The run stood in line until the machine had room for it.",
        Phase::Ready => "Before the first target: what changed, and which passes still count.",
        Phase::Built => "Something was building. Tests of another target may have run too.",
        Phase::Tested => "Only tests and checks ran, and nothing was building.",
        Phase::Finished => "After the last target: the report and what is kept of the run.",
    }
}

/// One part of it.
pub(crate) fn part(run: &CommandRun, phase: Phase, parts: &CommandParts) -> Tip {
    let ms = phase.of(parts);
    let share = fmt::percent(ms, run.whole_ms);
    let share = share.map_or_else(String::new, |share| format!(", {share} of the run"));
    let held = run
        .wait_kind
        .as_deref()
        .and_then(fastgate_status::wait::for_what);
    Tip::new(say::first_up(phase.words()))
        .fact("Took", format!("{}{share}", fmt::took(ms)))
        .maybe(
            "Waited",
            held.filter(|_| phase == Phase::Waited).map(str::to_owned),
        )
        .fact("Means", means(phase))
}

/// The whole run for the mouse over its bar in a list: each part that took time.
pub(crate) fn whole(run: &CommandRun) -> Option<Tip> {
    let parts = run.parts.read()?;
    let mut tip = Tip::new("Where the time went").fact("In all", fmt::took(run.whole_ms));
    for phase in Phase::ALL {
        let ms = phase.of(parts);
        if ms > 0 {
            let share = fmt::percent(ms, run.whole_ms).unwrap_or_default();
            tip = tip.fact(name(phase), format!("{}, {share}", fmt::took(ms)));
        }
    }
    Some(tip)
}

fn name(phase: Phase) -> &'static str {
    match phase {
        Phase::Waited => "Waited",
        Phase::Ready => "Got ready",
        Phase::Built => "Built",
        Phase::Tested => "Tested",
        Phase::Finished => "Finished",
    }
}
