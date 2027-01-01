//! Rust builds on the memory disk: off, the suggested room, or whole GiB set by hand, drawn
//! against the machine's memory and what is in use now.

use super::{no_sketch, offer, text};
use crate::commands::setup::choices::{Def, Machine, Offer, Spot, plain};
use fastgate_tui::setup::{Meter, Row, Sketch};

/// Where the row of sizes starts when none is suggested.
const FIRST: u64 = 2;

pub(in crate::commands::setup) fn ram(machine: &Machine) -> Def {
    let option = |used: u64, says: &str| Offer {
        warns: warning(used, machine).is_some(),
        ..offer(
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
    let suggested = machine.ram_gib.map(|gib| {
        let says = format!(
            "Suggested: a quarter of the memory disk's free room. Small edits build faster and \
             the drive wears less; the queue counts these {gib} GiB as taken."
        );
        option(gib, &says)
    });
    // The person decides, so every size is there, and one that is not recommended says why.
    let most = machine.memory_gib.or(machine.room_gib).unwrap_or(0);
    let manual = (1..=most).map(|n| Offer {
        row: Some(Row {
            name: "manual".to_owned(),
            entry: n == machine.ram_gib.unwrap_or(FIRST),
        }),
        ..match warning(n, machine) {
            Some(why) => option(n, &why),
            None => option(n, "Set by hand, in whole GiB, up to all the memory."),
        }
    });
    Def {
        spot: Spot::Home("ram.budget"),
        title: "Rust builds in memory",
        short: "Memory",
        helps: "Rust test builds can keep incremental files in memory on Linux, so edits write \
                less to your drive. This also works in linked worktrees that share build lanes. \
                The first build and all test programs stay on disk. After a restart rustc \
                can reuse the disk copy. You choose the size, and what is recommended is only \
                advice. Use `fastgate doctor` to size the budget from your runs."
            .to_owned(),
        shows: shows(machine),
        options: [off].into_iter().chain(suggested).chain(manual).collect(),
        recommended: 0,
        names: plain,
        own: no_sketch,
    }
}

/// What speaks against so many GiB, when something does. The size can be picked all the same.
fn warning(gib: u64, machine: &Machine) -> Option<String> {
    let advice = match machine.ram_most_gib {
        Some(0) => Some(
            "Not recommended with less than 32 GB of memory: tests cannot use what builds keep, \
             so runs can wait or get fewer threads."
                .to_owned(),
        ),
        Some(most) if gib > most => Some(format!(
            "More than the {most} GiB recommended here: tests cannot use what builds keep, so \
             runs can wait or get fewer threads."
        )),
        _ => None,
    };
    let room = machine.room_gib.filter(|room| gib > *room);
    let full = room.map(|room| {
        format!("The memory disk has {room} GiB free now, and builds cannot fill more.")
    });
    let said: Vec<String> = advice.into_iter().chain(full).collect();
    (!said.is_empty()).then(|| said.join(" "))
}

/// What the machine has, as far as it could be read, and the suggested room.
fn shows(machine: &Machine) -> String {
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
    said.push(match machine.ram_gib {
        Some(gib) => format!("{gib} GiB suggested"),
        None => "no size suggested".to_owned(),
    });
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
