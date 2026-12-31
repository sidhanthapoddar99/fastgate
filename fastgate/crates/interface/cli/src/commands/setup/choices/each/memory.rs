//! Rust builds on the memory disk: off, the suggested room, or whole GiB set by hand, drawn
//! against the machine's memory and what is in use now.

use super::{no_sketch, offer, text};
use crate::commands::setup::choices::{Def, Machine, Offer, Spot, plain};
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
        spot: Spot::Home("ram.budget"),
        title: "Rust builds in memory",
        short: "Memory",
        helps: "Rust test builds can keep incremental files in memory on Linux, so edits write \
                less to your drive. This also works in linked worktrees that share build lanes. \
                The first build and all test programs stay on disk. After a restart rustc \
                can reuse the disk copy. Use `fastgate doctor` to size the budget from your runs."
            .to_owned(),
        shows: shows(gib, machine),
        options: [off, suggested].into_iter().chain(manual).collect(),
        recommended: 0,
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

pub(in crate::commands::setup) fn empty_after() -> Def {
    let option = |label: &str, value: &str, says: &str| offer(label, text(value), says, None);
    Def {
        spot: Spot::Home("ram.empty-after"),
        title: "Release idle Rust builds from memory",
        short: "Idle builds",
        helps: "Choose how long a checkout keeps its files in RAM after its last Rust build. \
                Before freeing memory, fastgate saves packages that took at least a minute \
                to compile. A run waiting for memory can free idle builds sooner."
            .to_owned(),
        shows: "After the last Rust build in a checkout".to_owned(),
        options: vec![
            option("1 hour", "1h", "Free memory after a short break."),
            option("4 hours", "4h", "Keep builds through a long break."),
            option("12 hours", "12h", "Keep builds for the rest of the day."),
            option(
                "never",
                "never",
                "Turn off timed cleanup. Memory pressure still frees idle builds.",
            ),
        ],
        recommended: 1,
        names: plain,
        own: no_sketch,
    }
}
