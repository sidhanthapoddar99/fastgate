//! Rust builds on the memory disk: off, the suggested room, or whole GiB set by hand, drawn
//! against the machine's memory and what is in use now.

use super::{global, no_sketch, offer, text};
use crate::commands::setup::choices::{Def, Machine, Offer, plain};
use fastgate_tui::setup::{Meter, Row, Sketch};

pub(in crate::commands::setup) fn ram(gib: u64, machine: &Machine) -> Def {
    let option = |used: u64, says: &str| {
        offer(
            &format!("{used} GiB"),
            text(&format!("{used}GiB")),
            says,
            meter(used, machine),
        )
    };
    let off = offer(
        "off",
        None,
        "Builds stay on your drive, where cargo keeps them.",
        meter(0, machine),
    );
    let suggested = option(
        gib,
        &format!(
            "Suggested: a quarter of the memory disk's free room. Small edits build faster and \
             the drive wears less; the queue counts these {gib} GiB as taken."
        ),
    );
    let manual = (1..=machine.room_gib.unwrap_or(0) / 2).map(|n| Offer {
        row: Some(Row {
            name: "manual".to_owned(),
            entry: n == gib,
        }),
        ..option(
            n,
            "Set by hand, in whole GiB, up to half the memory disk's free room.",
        )
    });
    Def {
        spot: global("ram", "budget"),
        title: "Rust builds in memory",
        short: "Memory",
        helps: "Rust build output can live on the memory disk instead of your drive. It is only \
                a cache of the builds fastgate runs for tests: losing it never changes a result, \
                and your own `cargo build --release` stays where it is. After a restart the \
                memory disk is empty, so the first test build compiles everything once. \
                `fastgate doctor` can size it from your runs."
            .to_owned(),
        shows: shows(gib, machine),
        options: [off, suggested].into_iter().chain(manual).collect(),
        recommended: 0,
        also: None,
        names: plain,
        own: no_sketch,
    }
}

/// What the machine has, as far as it could be read, and the suggested room.
fn shows(gib: u64, machine: &Machine) -> String {
    let mut said = Vec::new();
    if let Some(all) = machine.memory_gib {
        said.push(format!("{all} GiB of memory"));
    }
    if let Some(busy) = machine.used_gib {
        said.push(format!("{busy} GiB in use now"));
    }
    if let Some(room) = machine.room_gib {
        said.push(format!("{room} GiB free on the memory disk"));
    }
    said.push(format!("{gib} GiB suggested"));
    format!("On this machine: {}", said.join(", "))
}

/// The machine's memory as [for Rust builds | in use now | free], when it could be read.
fn meter(used: u64, machine: &Machine) -> Option<Sketch> {
    let (all, busy) = (machine.memory_gib?, machine.used_gib?);
    Some(Sketch::Meter(Meter {
        filled: used,
        taken: busy,
        whole: all,
        filled_is: format!("{used} GiB for Rust builds"),
        taken_is: format!("{busy} GiB in use now"),
        rest_is: format!("{} GiB free", all.saturating_sub(busy + used)),
    }))
}
