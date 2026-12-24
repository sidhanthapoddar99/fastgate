//! Each choice: its words, its options with what each means, and the sketch of what each does on
//! this machine.

mod busy;
mod cleanup;
mod cores;
mod memory;
mod passes;

pub(super) use busy::{idle_cores, priority};
pub(super) use cleanup::{cache_days, history_days, old_builds_after, old_builds_keep};
pub(super) use cores::reserve;
pub(super) use memory::ram;
pub(super) use passes::passes;

use super::{Def, Machine, Offer, Spot, plain};
use fastgate_tui::Scheme;
use fastgate_tui::setup::Sketch;
use fastgate_workspace::config::edit::{Key, Setting};

fn offer(label: &str, value: Option<Setting>, says: &str, sketch: Option<Sketch>) -> Offer {
    Offer {
        label: label.to_owned(),
        value,
        says: says.to_owned(),
        sketch,
        row: None,
        also: None,
        warns: false,
    }
}

fn text(t: &str) -> Option<Setting> {
    Some(Setting::Text(t.to_owned()))
}

fn global(table: &'static str, name: &'static str) -> Spot {
    Spot::Global(Key { table, name })
}

fn no_sketch(_: &Setting, _: &Machine) -> Option<Sketch> {
    None
}

fn lines(lines: &[&str]) -> Option<Sketch> {
    Some(Sketch::Lines(
        lines.iter().map(|l| (*l).to_owned()).collect(),
    ))
}

pub(super) fn theme() -> Def {
    let options = Scheme::ALL
        .iter()
        .map(|s| offer(s.name(), text(s.name()), "", None))
        .collect();
    let recommended = Scheme::ALL
        .iter()
        .position(|s| *s == Scheme::Violet)
        .unwrap_or(0);
    Def {
        spot: Spot::View,
        title: "Colours of the live view",
        short: "Theme",
        helps: "How `fastgate tui` looks. This screen draws itself in the theme you pick, so move \
                through them to see each. Costs nothing."
            .to_owned(),
        shows: "A run in this theme".to_owned(),
        options,
        recommended,
        also: None,
        names: plain,
        own: no_sketch,
    }
}

pub(super) fn insights() -> Def {
    let result = "✓ 412 passed in 8.2s";
    Def {
        spot: global("general", "show-insights"),
        title: "Tips after a run",
        short: "Tips",
        helps: "fastgate keeps the time of every test, so it can see a test become slower, or a \
                new slow test appear."
            .to_owned(),
        shows: "The end of a run".to_owned(),
        options: vec![
            offer(
                "on",
                Some(Setting::Flag(true)),
                "A line or two after the result, only when something is new: what got slower, \
                 and the command that shows why.",
                lines(&[
                    result,
                    "Investigate the slowdown in core. The recent median rose from 6.1s to 8.2s.",
                    "  `fastgate times --slowest 20 -- core`",
                ]),
            ),
            offer(
                "off",
                Some(Setting::Flag(false)),
                "The result alone. `fastgate times` and the live view still show the times.",
                lines(&[result]),
            ),
        ],
        recommended: 0,
        also: None,
        names: plain,
        own: no_sketch,
    }
}
