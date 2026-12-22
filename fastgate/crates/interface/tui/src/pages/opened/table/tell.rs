//! All that is known of one row of the table, for the mouse over it.

use crate::app::opened::{OpenTarget, Spot};
use crate::fmt;
use crate::model::spent;
use crate::model::sum::Ratio;
use crate::pages::opened::{facts, words};
use crate::pages::ran::{self, NOT_KEPT};
use crate::pages::said::Tip;
use crate::theme::Phase;
use fastgate_status::{CommandParts, CommandRun};
use ratatui::text::Line;

pub(in crate::pages::opened) fn tip(
    run: &CommandRun,
    targets: &[OpenTarget<'_>],
    spot: Spot,
) -> Option<Tip> {
    let parts = run.parts.read();
    match spot {
        Spot::Startup => Some(startup(run, parts?)),
        Spot::Finishing => Some(finishing(parts?)),
        Spot::Whole => Some(whole(run)),
        Spot::Target(at) => {
            let target = targets.get(at)?;
            Some(match target.cost {
                Some(cost) => ran::target(cost),
                None => ran::never_started(target.name),
            })
        }
    }
}

/// How long a part took and what it is.
fn told(ms: u64, phase: Phase) -> String {
    format!("{}. {}", fmt::took(ms), ran::means(phase))
}

fn startup(run: &CommandRun, parts: &CommandParts) -> Tip {
    let waited = (parts.waited_ms > 0).then(|| told(parts.waited_ms, Phase::Waited));
    let ready = (parts.ready_ms > 0).then(|| told(parts.ready_ms, Phase::Ready));
    let held = words::held_by(run).filter(|_| parts.waited_ms > 0);
    Tip::new("fastgate's own start")
        .maybe("Waited", waited)
        .maybe("What for", held.map(str::to_owned))
        .maybe("Got ready", ready)
        .fact("Threads", NOT_KEPT)
}

fn finishing(parts: &CommandParts) -> Tip {
    Tip::new("fastgate's own end")
        .fact("Finished", told(parts.finished_ms, Phase::Finished))
        .fact("Threads", NOT_KEPT)
}

fn whole(run: &CommandRun) -> Tip {
    let parts = ran::whole(run).unwrap_or_else(|| {
        let why = run.parts.why().unwrap_or(NOT_KEPT);
        Tip::default()
            .fact("In all", fmt::took(run.whole_ms))
            .fact("Its parts", format!("{}: {why}", fmt::UNKNOWN))
    });
    let tip = Tip {
        title: Line::raw("The whole run, on its own clock"),
        ..parts
    };
    tip.fact("Threads", threads(run)).fact(
        "Sums",
        "Targets run side by side, so the rows above do not add up to this one. It counts each \
         moment once.",
    )
}

/// The key number over the page leaves out the wait and fastgate's own time, so both are said.
fn threads(run: &CommandRun) -> String {
    let all = spent::busy_whole(run);
    if all == Ratio::Unknown {
        return NOT_KEPT.to_owned();
    }
    let all = format!("{} busy on average", all.show(fmt::threads));
    match facts::threads(run) {
        Ratio::Unknown => all,
        worked => format!(
            "{all}, {} while it built or tested",
            worked.show(fmt::threads)
        ),
    }
}
