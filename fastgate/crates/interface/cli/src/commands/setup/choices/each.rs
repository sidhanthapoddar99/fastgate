//! Each choice: its words, its options with what each means, and the sketch of what each does on
//! this machine.

use super::{Def, Machine, Offer, Spot};
use fastgate_base::amount::{Amount, Unit, parse};
use fastgate_tui::Scheme;
use fastgate_tui::setup::{Meter, Row, Sketch};
use fastgate_workspace::config::edit::{Key, Setting};

const MIB: i64 = 1 << 20;

fn offer(label: &str, value: Option<Setting>, says: &str, sketch: Option<Sketch>) -> Offer {
    Offer {
        label: label.to_owned(),
        value,
        says: says.to_owned(),
        sketch,
        row: None,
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
        own: no_sketch,
    }
}

pub(super) fn reserve(machine: &Machine) -> Def {
    let cores = machine.threads;
    Def {
        spot: global("reserve", "cpu"),
        title: "Cores kept free for everything else",
        short: "Cores",
        helps: "fastgate runs the tests of every project and every agent through one queue on \
                this machine. The queue never uses the cores kept free, so your editor and your \
                agents stay quick while tests run."
            .to_owned(),
        shows: match cores {
            Some(n) => format!("On this machine, {n} cores"),
            None => "On this machine".to_owned(),
        },
        options: [
            share(
                cores,
                "25%",
                "Balanced.",
                "the rest stay free for everything else.",
            ),
            share(
                cores,
                "50%",
                "A quiet machine.",
                "a run that could use every core takes longer.",
            ),
            share(
                cores,
                "10%",
                "The fastest tests.",
                "the editor can lag during a large build.",
            ),
        ]
        .into_iter()
        .chain(cores.map(manual).into_iter().flatten())
        .collect(),
        recommended: 0,
        own: |value, machine| match (value, machine.threads) {
            (Setting::Text(t), Some(n)) => cores_meter(t, n),
            (Setting::Number(c), Some(n)) => cores_meter(&c.to_string(), n),
            _ => None,
        },
    }
}

/// A share of the cores kept free: what it is, what tests get of this machine, and what follows.
fn share(cores: Option<u64>, label: &str, what: &str, after: &str) -> Offer {
    let says = match cores.and_then(|n| Some((n, kept(label, n)?))) {
        Some((n, k)) => format!("{what} Tests use {} of {n} cores; {after}", n - k),
        None => format!("{what} {after}"),
    };
    let sketch = cores.and_then(|n| cores_meter(label, n));
    offer(label, text(label), &says, sketch)
}

/// A count of cores kept free, set by hand: one option for each count that leaves tests a core,
/// shown as one row that starts on the count the recommended share keeps.
fn manual(cores: u64) -> Vec<Offer> {
    let entry = kept("25%", cores);
    (0..cores)
        .map(|k| Offer {
            label: format!("{k} kept free"),
            value: text(&k.to_string()),
            says: format!("Tests use {} of {cores} cores; {k} stay free.", cores - k),
            sketch: cores_meter(&k.to_string(), cores),
            row: Some(Row {
                name: "manual".to_owned(),
                entry: Some(k) == entry,
            }),
        })
        .collect()
}

/// The cores a reserve keeps of `cores`, by the rule the queue follows.
fn kept(value: &str, cores: u64) -> Option<u64> {
    let amount: Amount = parse(value, Unit::Threads).ok()?;
    Some(fastgate_schedule::model::reserved_threads(amount, cores))
}

fn cores_meter(value: &str, cores: u64) -> Option<Sketch> {
    let kept = kept(value, cores)?;
    Some(Sketch::Meter(Meter {
        filled: cores - kept,
        whole: cores,
        filled_is: format!("{} cores for tests", cores - kept),
        rest_is: format!("{kept} kept free"),
    }))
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
        own: no_sketch,
    }
}

pub(super) fn passes() -> Def {
    let option = |mib: u64, says: &str| {
        offer(
            &mib_label(mib),
            pass_value(mib),
            says,
            Some(passes_chart(mib)),
        )
    };
    Def {
        spot: global("retention", "max-pass-bytes"),
        title: "Room for stored passes, per project",
        short: "Passes",
        helps: "When nothing a test reads has changed, fastgate answers with the pass it stored \
                instead of running the test again, in every worktree. Each project gets this \
                much disk for them, and its oldest passes go first when it is full. The same room \
                holds for every project on this machine."
            .to_owned(),
        shows: "What stored passes save, in an example project whose first run takes a minute"
            .to_owned(),
        options: [
            option(512, "Keeps the passes of several branches and worktrees."),
            option(
                2048,
                "For a large project or many worktrees: more passes stay, so fewer tests run again.",
            ),
            option(128, "Saves disk. With many branches, more tests run again."),
        ]
        .into_iter()
        .chain((1..=PASS_STEPS).map(|n| {
            let mib = n * PASS_STEP;
            Offer {
                row: Some(Row {
                    name: "manual".to_owned(),
                    entry: mib == 512,
                }),
                ..option(mib, "Set by hand, in steps of 128 MiB.")
            }
        }))
        .collect(),
        recommended: 0,
        own: |value, _| match value {
            Setting::Number(bytes) => u64::try_from(*bytes).ok().map(|b| passes_chart(b >> 20)),
            _ => None,
        },
    }
}

/// The manual row's step, and how many steps it has: 128 MiB to 16 GiB.
const PASS_STEP: u64 = 128;
const PASS_STEPS: u64 = 128;

fn pass_value(mib: u64) -> Option<Setting> {
    i64::try_from(mib).ok().map(|m| Setting::Number(m * MIB))
}

/// MiB under a GiB, else GiB with only the decimals it needs, such as `1.125 GiB`.
fn mib_label(mib: u64) -> String {
    if mib < 1024 {
        return format!("{mib} MiB");
    }
    let gib = format!("{:.3}", mib as f64 / 1024.0);
    format!("{} GiB", gib.trim_end_matches('0').trim_end_matches('.'))
}

/// Room under this keeps too few passes for a branch left a week, in the example.
const KEEPS_A_WEEK: u64 = 512;

/// An example project whose first run builds for 40 s and tests for 20 s: what a stored pass
/// saves when nothing changed, after a small edit, and back on a branch from last week, which
/// keeps its passes only with room enough.
fn passes_chart(mib: u64) -> Sketch {
    use fastgate_tui::setup::{Kind, Lane, Part};
    let part = |kind, tenths| Part { kind, tenths };
    let full = vec![part(Kind::Build, 400), part(Kind::Test, 200)];
    let answered = vec![part(Kind::Test, 3), part(Kind::Saved, 597)];
    let lane = |label: &str, parts: Vec<Part>, note: &str| Lane {
        label: label.to_owned(),
        parts,
        note: note.to_owned(),
    };
    let week = if mib >= KEEPS_A_WEEK {
        lane(
            "Last week's branch",
            answered.clone(),
            "0.3 s: its passes are still stored",
        )
    } else {
        lane(
            "Last week's branch",
            full.clone(),
            "60 s: its passes were removed for room",
        )
    };
    Sketch::Chart(vec![
        lane("First run", full, "60 s"),
        lane("Nothing changed", answered, "0.3 s"),
        lane(
            "Small edit",
            vec![
                part(Kind::Build, 40),
                part(Kind::Test, 10),
                part(Kind::Saved, 550),
            ],
            "5 s: only what the edit reaches",
        ),
        week,
    ])
}

pub(super) fn old_builds() -> Def {
    Def {
        spot: global("retention", "clean-old-builds"),
        title: "Clean old Rust builds once a day",
        short: "Clean-up",
        helps: "For incremental builds, the Rust compiler keeps old copies of each crate, and \
                `target/` grows by gigabytes. Once a day, fastgate removes the copies no build \
                wrote for two days, and always keeps the eight newest of each crate."
            .to_owned(),
        shows: "One crate's old copies, day by day".to_owned(),
        options: vec![
            offer(
                "on",
                Some(Setting::Flag(true)),
                "Saves many gigabytes. A crate left alone that long builds a little longer once.",
                lines(&[
                    "day 0 ─────── day 1 ─────── day 2 ─────── day 3",
                    "built         unused        unused        old copies removed, 8 newest kept",
                ]),
            ),
            offer(
                "off",
                Some(Setting::Flag(false)),
                "Old copies stay until you remove them, for example with `cargo clean`.",
                lines(&[
                    "day 0 ─────── day 1 ─────── day 2 ─────── day 3",
                    "built         unused        unused        old copies still on disk",
                ]),
            ),
        ],
        recommended: 0,
        own: no_sketch,
    }
}

pub(super) fn ram(gib: u64, machine: &Machine) -> Def {
    let room = machine.room_gib;
    let option = |used: u64, says: &str| {
        offer(
            &format!("{used} GiB"),
            text(&format!("{used}GiB")),
            says,
            room.map(|room| memory_meter(used, room)),
        )
    };
    let off = offer(
        "off",
        None,
        "Builds stay on your drive, where cargo keeps them.",
        room.map(|room| memory_meter(0, room)),
    );
    let offered = option(
        gib,
        &format!(
            "Small edits build faster and the drive wears less. Uses up to {gib} GiB of memory, \
             which the queue counts as taken."
        ),
    );
    let manual = (1..=room.unwrap_or(0) / 2).map(|n| Offer {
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
                and your own `cargo build --release` stays where it is. After a restart the memory \
                disk is empty, so the first test build compiles everything once. \
                `fastgate doctor` can size it from your runs."
            .to_owned(),
        shows: match (machine.memory_gib, room) {
            (Some(all), Some(room)) => {
                format!(
                    "Memory on this machine: {all} GiB in all, {room} GiB free on its memory disk"
                )
            }
            _ => "The memory disk on this machine".to_owned(),
        },
        options: [off, offered].into_iter().chain(manual).collect(),
        recommended: 0,
        own: no_sketch,
    }
}

/// `used` GiB of the memory disk's `room` for Rust builds, and what stays free of it.
fn memory_meter(used: u64, room: u64) -> Sketch {
    Sketch::Meter(Meter {
        filled: used,
        whole: room,
        filled_is: format!("{used} GiB for Rust builds"),
        rest_is: format!("{} GiB stays free", room.saturating_sub(used)),
    })
}
