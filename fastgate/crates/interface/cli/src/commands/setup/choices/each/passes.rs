//! Stored passes: off, or the disk each project keeps for them, with a chart of what each room
//! saves in an example project.

use super::{global, offer};
use crate::commands::setup::choices::{Def, Offer, plain};
use fastgate_tui::setup::{Kind, Lane, Part, Row, Sketch};
use fastgate_workspace::config::edit::Setting;

const MIB: i64 = 1 << 20;

/// The manual row's step, and how many steps it has: 128 MiB to 16 GiB.
const STEP: u64 = 128;
const STEPS: u64 = 128;

/// The room, in MiB, that keeps a branch's passes for a day, a week and a month in the example.
const KEEPS_A_DAY: u64 = 256;
const KEEPS_A_WEEK: u64 = 512;
const KEEPS_A_MONTH: u64 = 2048;

pub(in crate::commands::setup) fn passes() -> Def {
    let option =
        |mib: u64, says: &str| offer(&mib_label(mib), value(mib), says, Some(chart(Some(mib))));
    let off = Offer {
        also: Some(Setting::Flag(false)),
        warns: true,
        ..offer(
            "off",
            None,
            "⚠ No stored passes: every run builds and tests again, so fastgate saves no time. \
             The same as `--no-cache` on every run; a project that sets its own `reuse` keeps it.",
            Some(chart(None)),
        )
    };
    let manual = (1..=STEPS).map(|n| Offer {
        row: Some(Row {
            name: "manual".to_owned(),
            entry: n * STEP == KEEPS_A_WEEK,
        }),
        ..option(n * STEP, "Set by hand, in steps of 128 MiB.")
    });
    Def {
        spot: global("retention", "max-pass-bytes"),
        title: "Stored passes, and their room per project",
        short: "Passes",
        helps: "When nothing a test reads has changed, fastgate answers with the pass it stored \
                instead of running the test again, in every worktree. Each project gets this \
                much disk for them, and `fastgate cache prune --apply` removes the oldest passes \
                above it. The same room holds for every project on this machine."
            .to_owned(),
        shows: "What stored passes save, in an example project whose first run takes a minute"
            .to_owned(),
        options: [
            off,
            option(
                KEEPS_A_DAY,
                "Keeps yesterday's branches; older ones run again.",
            ),
            option(KEEPS_A_WEEK, "Keeps a week of branches and worktrees."),
            option(
                KEEPS_A_MONTH,
                "For a large project or many worktrees: a month of branches stays.",
            ),
        ]
        .into_iter()
        .chain(manual)
        .collect(),
        recommended: 2,
        also: Some(global("cache", "reuse")),
        names: plain,
        own: |value, _| match value {
            Setting::Number(bytes) => u64::try_from(*bytes).ok().map(|b| chart(Some(b >> 20))),
            _ => None,
        },
    }
}

fn value(mib: u64) -> Option<Setting> {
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

fn lane(label: &str, parts: Vec<Part>, note: &str) -> Lane {
    Lane {
        label: label.to_owned(),
        parts,
        note: note.to_owned(),
    }
}

fn part(kind: Kind, tenths: u32) -> Part {
    Part { kind, tenths }
}

/// An example project whose first run builds for 40 s and tests for 20 s, with `room` MiB for
/// passes, or none: what a stored pass saves when nothing changed, after a small edit, and back
/// on branches left a day, a week and a month, which keep their passes only with room enough.
fn chart(room: Option<u64>) -> Sketch {
    let full = || vec![part(Kind::Build, 400), part(Kind::Test, 200)];
    let answered = || vec![part(Kind::Test, 3), part(Kind::Saved, 597)];
    let back = |label: &str, keeps: u64| match room {
        Some(mib) if mib >= keeps => lane(label, answered(), "0.3 s: its passes are still stored"),
        Some(_) => lane(label, full(), "60 s: its passes were removed for room"),
        None => lane(label, full(), "60 s"),
    };
    let (nothing, edit) = match room {
        Some(_) => (
            lane("Nothing changed", answered(), "0.3 s"),
            lane(
                "Small edit",
                vec![
                    part(Kind::Build, 40),
                    part(Kind::Test, 10),
                    part(Kind::Saved, 550),
                ],
                "5 s: only what the edit reaches",
            ),
        ),
        None => (
            lane(
                "Nothing changed",
                vec![part(Kind::Build, 10), part(Kind::Test, 200)],
                "21 s: every test runs again",
            ),
            lane(
                "Small edit",
                vec![part(Kind::Build, 40), part(Kind::Test, 200)],
                "24 s: every test runs again",
            ),
        ),
    };
    Sketch::Chart(vec![
        lane("First run", full(), "60 s"),
        nothing,
        edit,
        back("Yesterday's branch", KEEPS_A_DAY),
        back("Last week's branch", KEEPS_A_WEEK),
        back("Last month's branch", KEEPS_A_MONTH),
    ])
}
