//! Manual pruning of separate result files. Graph reuse follows the age limit.

use super::offer;
use crate::commands::setup::choices::{Def, Offer, Spot, plain};
use fastgate_tui::setup::{Kind, Lane, Part, Row, Sketch};
use fastgate_workspace::config::edit::Setting;

const MIB: i64 = 1 << 20;

/// The manual row's step, and how many steps it has: 128 MiB to 16 GiB.
const STEP: u64 = 128;
const STEPS: u64 = 128;

const DEFAULT_MIB: u64 = 512;

pub(in crate::commands::setup) fn passes() -> Def {
    let option = |mib: u64, says: &str| offer(&mib_label(mib), value(mib), says, Some(chart()));
    let manual = (1..=STEPS).map(|n| Offer {
        row: Some(Row {
            name: "manual".to_owned(),
            entry: n * STEP == DEFAULT_MIB,
        }),
        ..option(n * STEP, "In steps of 128 MiB.")
    });
    Def {
        spot: Spot::Home("retention.max-pass-bytes"),
        title: "Stored passes, and their room per project",
        short: "Passes",
        helps: "Run fastgate cache prune to preview cleanup. Add --apply to remove separate \
                result files above this limit in each project, oldest first. The graph can \
                reuse results for up to 30 days. The byte limit leaves that history alone. To \
                change how long unused graphs stay, set cache-days."
            .to_owned(),
        shows: "Example run times with graph reuse at any byte limit".to_owned(),
        options: [
            option(256, "Keep fewer files."),
            option(DEFAULT_MIB, "The default limit."),
            option(2048, "Allow more space per project."),
        ]
        .into_iter()
        .chain(manual)
        .collect(),
        recommended: 1,
        names: plain,
        own: |value, _| match value {
            Setting::Number(_) => Some(chart()),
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

/// The graph can serve an unchanged branch for up to 30 days.
fn chart() -> Sketch {
    let full = || vec![part(Kind::Build, 400), part(Kind::Test, 200)];
    let answered = || vec![part(Kind::Test, 3)];
    let edit = vec![part(Kind::Build, 40), part(Kind::Test, 10)];
    Sketch::Chart(vec![
        lane("First run", full(), "60 s"),
        lane("Nothing changed", answered(), "0.3 s"),
        lane("Small edit", edit, "5 s: what it reaches"),
        lane("Yesterday's branch", answered(), "0.3 s: still stored"),
        lane("Last week's branch", answered(), "0.3 s: still stored"),
        lane("Last month's branch", full(), "60 s: over 30 days"),
    ])
}
