//! All that is known of one row of the table, for the mouse over it.

use crate::app::opened::Spot;
use crate::cx::Cx;
use crate::fmt;
use crate::model::spent;
use crate::model::sum::Ratio;
use crate::pages::opened::timebox::Drawn;
use crate::pages::opened::{facts, words};
use crate::pages::ran::{self, NOT_KEPT};
use crate::pages::said::Tip;
use fastgate_status::CommandRun;
use ratatui::text::Line;

pub(in crate::pages::opened) fn tip(cx: &Cx<'_>, drawn: &Drawn<'_>, spot: Spot) -> Tip {
    match spot {
        Spot::Whole => whole(drawn.run),
        Spot::Target(at) => {
            let target = &drawn.targets[at];
            match target.cost {
                Some(cost) => ran::target(cx, cost),
                None => ran::never_started(target.name),
            }
        }
    }
}

fn whole(run: &CommandRun) -> Tip {
    let parts = ran::whole(run).unwrap_or_else(|| {
        let why = run.parts.why().unwrap_or(NOT_KEPT);
        Tip::default()
            .fact("In all", fmt::took(run.whole_ms))
            .fact("Its parts", format!("{}: {why}", fmt::UNKNOWN))
    });
    let waited = run.parts.read().is_some_and(|parts| parts.waited_ms > 0);
    let held = words::held_by(run).filter(|_| waited);
    let tip = Tip {
        title: Line::raw("The whole run, on its own clock"),
        ..parts
    };
    tip.maybe("What for", held.map(|what| format!("It waited {what}.")))
        .fact("Threads", threads(run))
        .fact(
            "Sums",
            "Targets run side by side, so their rows do not add up to this one. It counts each \
             moment once: as building while anything builds, as testing while only tests run.",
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
