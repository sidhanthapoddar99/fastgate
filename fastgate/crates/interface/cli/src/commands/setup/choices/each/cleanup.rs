//! The clean-up: how many days the history stays, how many days what a run can make again stays
//! unused, how many make an old copy of a Rust build old, 0 for off, and how many copies of each crate
//! always stay.

use super::{global, no_sketch, offer};
use crate::commands::setup::choices::{Def, Offer, plain};
use fastgate_tui::setup::{Meter, Row, Sketch};
use fastgate_workspace::config::edit::Setting;
use fastgate_workspace::config::keys::global::{CACHE_DAYS, HISTORY_DAYS};

/// The days the manual row offers, and the copies.
const MOST_DAYS: u32 = 30;
const MOST_KEPT: u32 = 32;

pub(in crate::commands::setup) fn history_days() -> Def {
    let most = *HISTORY_DAYS.end();
    let option = |days: u32, says: &str| {
        let shows = stays(days, most, "removed");
        offer(&days_label(days), number(days), says, Some(shows))
    };
    let by_hand = std::iter::once(*HISTORY_DAYS.start()).chain((10..=most).step_by(5));
    let manual = by_hand.map(|days| Offer {
        row: row(days == 90),
        ..option(days, "Set by hand, 7 to 365 days.")
    });
    Def {
        spot: global("retention", "history-days"),
        title: "Days the history of runs stays",
        short: "History",
        helps: "The history holds what each command ran, what failed and how long each part took. \
                The Activity page and `fastgate analyze` read it. After an answer, at most once a \
                day, fastgate removes the older days. The newest runs of each target stay, so it \
                always knows how long one takes."
            .to_owned(),
        shows: "How long a day stays, out of the 365 you can set".to_owned(),
        options: [
            option(
                30,
                "The least disk. A month is enough to see what got slower.",
            ),
            option(90, "A quarter of a year to look back on."),
            option(180, "Half a year, for a project with a long release cycle."),
            option(365, "A whole year; takes the most disk."),
        ]
        .into_iter()
        .chain(manual)
        .collect(),
        recommended: 1,
        also: None,
        names: plain,
        own: no_sketch,
    }
}

pub(in crate::commands::setup) fn cache_days() -> Def {
    let most = *CACHE_DAYS.end();
    let option = |days: u32, says: &str| {
        let shows = stays(days, most, "removed, and made again when needed");
        offer(&days_label(days), number(days), says, Some(shows))
    };
    let manual = CACHE_DAYS.map(|days| Offer {
        row: row(days == most),
        ..option(days, "Set by hand, 1 to 30 days.")
    });
    Def {
        spot: global("retention", "cache-days"),
        title: "Days unused passes, logs and builds stay",
        short: "Unused",
        helps: "Stored passes, logs, and the builds in fastgate's own folders go once nobody used \
                them for this many days. A run makes again what it misses, so this only costs it \
                time. The newest pass of each target stays for 30 days, and no pass answers for \
                longer. Your project's own `target/` and `node_modules` are never touched."
            .to_owned(),
        shows: "How long it stays unused, out of the 30 days you can set".to_owned(),
        options: [
            option(
                7,
                "The least disk. A branch you left for a week starts anew.",
            ),
            option(14, "Two weeks away cost nothing."),
            option(30, "The most a pass can answer; takes the most disk."),
        ]
        .into_iter()
        .chain(manual)
        .collect(),
        recommended: 2,
        also: None,
        names: plain,
        own: no_sketch,
    }
}

pub(in crate::commands::setup) fn old_builds_after() -> Def {
    let option =
        |days: u32, says: &str| offer(&days_label(days), number(days), says, Some(timeline(days)));
    let off = Offer {
        warns: true,
        ..offer(
            "off",
            number(0),
            "⚠ Old copies, and the builds of checkouts that are gone, stay until you run \
             `fastgate cache prune --apply`, and the disk fills up.",
            Some(timeline(0)),
        )
    };
    let manual = (1..=MOST_DAYS).map(|days| Offer {
        row: row(days == 2),
        ..option(days, "Set by hand, 1 to 30 days.")
    });
    Def {
        spot: global("retention", "old-builds-after-days"),
        title: "Clean old Rust builds: after how many days",
        short: "Clean-up",
        helps: "For incremental builds, the Rust compiler keeps old copies of each crate, and \
                `target/` grows by gigabytes. Once a day, fastgate removes the copies no build \
                wrote for this many days, and its own build folders of checkouts that are gone. \
                Stored passes and your finished builds are never touched; a crate whose copy \
                went builds a little longer once."
            .to_owned(),
        shows: "How long an old copy stays, out of the 30 days you can set".to_owned(),
        options: [
            off,
            option(
                1,
                "Frees the most disk. A crate you come back to after a day builds longer once.",
            ),
            option(2, "Saves many gigabytes; a weekend away removes nothing."),
            option(
                4,
                "Keeps copies longer, so going back rebuilds less; `target/` stays bigger.",
            ),
        ]
        .into_iter()
        .chain(manual)
        .collect(),
        recommended: 2,
        also: None,
        names: plain,
        own: no_sketch,
    }
}

pub(in crate::commands::setup) fn old_builds_keep() -> Def {
    let option = |kept: u32, says: &str| {
        offer(
            &format!("{kept} copies"),
            number(kept),
            says,
            Some(copies(kept)),
        )
    };
    let manual = (1..=MOST_KEPT).map(|kept| Offer {
        row: row(kept == 8),
        ..option(kept, "Set by hand, 1 to 32 copies.")
    });
    Def {
        spot: global("retention", "old-builds-keep"),
        title: "Clean old Rust builds: copies of each crate always kept",
        short: "Kept",
        helps: "The cleanup never removes the newest copies of a crate, whatever their age. Each \
                way you build a crate makes its own copy: one round of `build`, `check` and \
                `clippy`, each also for the tests, makes six."
            .to_owned(),
        shows: "One crate's copies, newest first, out of the 32 that can stay".to_owned(),
        options: [
            option(2, "The least disk. Most switches build again."),
            option(
                4,
                "Less disk. Switching between building and checking can build again.",
            ),
            option(
                8,
                "One whole round of build, check and clippy stays, and a little more.",
            ),
            option(12, "More profiles or features stay; more disk."),
            option(16, "For many profiles or features; the most disk."),
        ]
        .into_iter()
        .chain(manual)
        .collect(),
        recommended: 2,
        also: None,
        names: plain,
        own: no_sketch,
    }
}

fn number(n: u32) -> Option<Setting> {
    Some(Setting::Number(i64::from(n)))
}

fn row(entry: bool) -> Option<Row> {
    Some(Row {
        name: "manual".to_owned(),
        entry,
    })
}

fn days_label(days: u32) -> String {
    if days == 1 {
        "1 day".to_owned()
    } else {
        format!("{days} days")
    }
}

/// The days an old copy stays, out of the most that can be set; 0 is off, and it stays for good.
fn timeline(days: u32) -> Sketch {
    if days > 0 {
        return stays(days, MOST_DAYS, "removed, but for the newest copies");
    }
    meter(
        MOST_DAYS,
        MOST_DAYS,
        "stays until you remove it".to_owned(),
        "",
    )
}

/// So many days out of the `most` that can be set, and what comes after them.
fn stays(days: u32, most: u32, then: &str) -> Sketch {
    let then = if days < most { then } else { "" };
    meter(days, most, format!("stays {}", days_label(days)), then)
}

fn meter(filled: u32, whole: u32, filled_is: String, rest_is: &str) -> Sketch {
    Sketch::Meter(Meter {
        filled: u64::from(filled),
        taken: 0,
        whole: u64::from(whole),
        filled_is,
        taken_is: String::new(),
        rest_is: rest_is.to_owned(),
    })
}

/// The copies of one crate: those that always stay, out of the most that can, and the older
/// ones that go once they are old.
fn copies(kept: u32) -> Sketch {
    let filled_is = format!("{kept} newest always kept");
    meter(kept, MOST_KEPT, filled_is, "older ones removed once old")
}
