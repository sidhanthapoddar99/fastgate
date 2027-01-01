//! Each choice: its words, its options with what each means, and the sketch of what each does on
//! this machine.

mod busy;
mod cleanup;
mod cores;
mod memory;
mod passes;

pub(super) use busy::{idle_cores, priority};
pub(super) use cleanup::{cache_days, history_days, old_builds_after, old_builds_keep};
pub(super) use cores::{memory_share, reserve};
pub(super) use memory::{advice, empty_after, ram};
pub(super) use passes::passes;

use super::{Def, Machine, Offer, Spot, plain};
use fastgate_tui::Scheme;
use fastgate_tui::setup::Sketch;
use fastgate_workspace::config::edit::Setting;

fn offer(label: &str, value: Option<Setting>, says: &str, sketch: Option<Sketch>) -> Offer {
    Offer {
        label: label.to_owned(),
        value,
        says: says.to_owned(),
        sketch,
        row: None,
        warns: false,
    }
}

fn text(t: &str) -> Option<Setting> {
    Some(Setting::Text(t.to_owned()))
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
        names: plain,
        own: no_sketch,
    }
}

pub(super) fn insights() -> Def {
    let result = "✓ 412 passed in 8.2s";
    Def {
        spot: Spot::Home("show-insights"),
        title: "Tips after a run",
        short: "Tips",
        helps: "fastgate can spot checks whose times vary widely and tests that write a lot of \
                output."
            .to_owned(),
        shows: "The end of a run".to_owned(),
        options: vec![
            offer(
                "on",
                Some(Setting::Flag(true)),
                "Show a hint after the result when a problem is new or has grown.",
                lines(&[
                    result,
                    "Performance insights",
                    "  FG6915: Check core for real-time waits or load-sensitive setup. Its p95 is \
                     8.2s against a 3.1s median.",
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
        names: plain,
        own: no_sketch,
    }
}
