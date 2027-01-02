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
    let off = offer("off", None, "Builds stay on your drive.", meter(0, machine));
    let suggested = machine.ram_gib.map(|gib| {
        let says = "A quarter of the free space on the memory disk.";
        option(gib, says)
    });
    // The person decides, so every size is there, and one that is not recommended says why.
    let most = machine
        .memory_bytes
        .map(|b| b >> 30)
        .or(machine.room_gib)
        .unwrap_or(0);
    let manual = (1..=most).map(|n| Offer {
        row: Some(Row {
            name: "manual".to_owned(),
            entry: n == machine.ram_gib.unwrap_or(FIRST),
        }),
        ..match warning(n, machine) {
            Some(why) => option(n, &why),
            None => option(n, "Choose any whole GiB."),
        }
    });
    let full = machine
        .memory_bytes
        .filter(|b| b % (1 << 30) != 0)
        .map(|bytes| {
            let why = machine.disk.and_then(|(total, mount)| {
                crate::commands::doctor::disk_advice(bytes, total, mount)
            });
            Offer {
                row: Some(Row {
                    name: "manual".into(),
                    entry: false,
                }),
                warns: true,
                ..offer(
                    "100%",
                    text("100%"),
                    why.as_deref().unwrap_or("Tests may wait for memory."),
                    meter(bytes.div_ceil(1 << 30), machine),
                )
            }
        });
    Def {
        spot: Spot::Home("ram.budget"),
        title: "Rust builds in memory",
        short: "Memory",
        helps: "This ceiling leaves memory free until builds use it or need room to write. Only incremental Rust files go here.".into(),
        shows: shows(machine),
        options: [off].into_iter().chain(suggested).chain(manual).chain(full).collect(),
        recommended: 0,
        names: plain,
        own: |value,machine|meter(configured(value,machine)?.div_ceil(1<<30),machine),
    }
}

fn configured(value: &fastgate_workspace::config::edit::Setting, machine: &Machine) -> Option<u64> {
    use fastgate_base::amount::{Unit, parse};
    let amount = parse(&super::super::label(value), Unit::Memory).ok()?;
    Some(amount.of(machine.memory_bytes?))
}

pub(in crate::commands::setup::choices) fn advice(
    value: &fastgate_workspace::config::edit::Setting,
    machine: &Machine,
) -> Option<String> {
    let bytes = configured(value, machine)?;
    if let Some((total, mount)) = machine.disk
        && let Some(why) = crate::commands::doctor::disk_advice(bytes, total, mount)
    {
        return Some(why);
    }
    warning(bytes >> 30, machine)
}

/// What speaks against so many GiB, when something does. The size can be picked all the same.
fn warning(gib: u64, machine: &Machine) -> Option<String> {
    if let Some(why) = machine
        .disk
        .and_then(|(total, mount)| crate::commands::doctor::disk_advice(gib << 30, total, mount))
    {
        return Some(why);
    }
    let advice = match machine.ram_most_gib {
        Some(0) => Some("With less than 32 GB, tests may wait for memory.".to_owned()),
        Some(most) if gib > most => Some(format!(
            "Above the {most} GiB recommended, tests may wait for memory."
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
    if let Some(all) = machine.memory_bytes.map(|b| b >> 30) {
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

/// An upper limit does not take memory away from other programs.
fn meter(used: u64, machine: &Machine) -> Option<Sketch> {
    let all = machine.memory_bytes?.div_ceil(1 << 30);
    Some(Sketch::Meter(Meter {
        filled: used,
        marks: machine.ram_most_gib.map(|m| (m, "GiB".into())),
        taken: 0,
        whole: all,
        filled_is: format!("Up to {used} GiB for Rust builds"),
        taken_is: String::new(),
        rest_is: String::new(),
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
