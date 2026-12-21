//! The key numbers: the usual run, what got slower, what the time goes to, how busy the threads
//! were, and what reuse saved.

use super::rows::Row;
use crate::cx::{Cx, Gap};
use crate::fmt::{self, count};
use crate::model::speed::{Change, spread_middle};
use crate::model::sum::Ratio;
use crate::model::totals::{Totals, all_counted, days, parts, threads_busy, total, wholes};
use crate::pages::{self, Tile, Told};
use crate::say::{self, fitting};
use crate::theme::Role;
use crate::widgets::dash;
use fastgate_status::{CommandParts, Commands};
use ratatui::text::{Line, Span};

/// Sums over the range, worked out with the rows.
pub(super) struct Sums {
    runs: usize,
    usual: Option<u64>,
    runs_before: usize,
    before: Option<u64>,
    /// Whether every day before was counted.
    before_counted: bool,
    parts: CommandParts,
    parts_unknown: u64,
    totals: Totals,
}

pub(super) fn sums(cx: &Cx<'_>, c: &Commands) -> Sums {
    let (project, range) = (cx.scope.project.as_deref(), cx.scope.range);
    let now = wholes(c, project, range.window());
    let before = wholes(c, project, range.before());
    let (parts, parts_unknown) = parts(c, project, range.window());
    Sums {
        runs: usize::try_from(now.count()).unwrap_or(usize::MAX),
        usual: spread_middle(&now),
        runs_before: usize::try_from(before.count()).unwrap_or(usize::MAX),
        before: spread_middle(&before),
        before_counted: all_counted(c, &cx.facts.time, range.before()),
        parts,
        parts_unknown,
        totals: total(days(c, project, range.window())),
    }
}

type Tell = pages::Tell<Row, Sums>;

const SMALL: &[(&str, u16, Tell)] = &[
    ("Usual run", 20, usual),
    ("Getting slower", 22, slower),
    ("Build, test", 18, split),
    (REUSED, 20, saved),
];
const WIDE: &[(&str, u16, Tell)] = &[
    ("Usual run", 23, usual),
    ("Getting slower", 25, slower),
    ("Build against test", 25, split),
    ("Threads kept busy", 25, threads),
    (REUSED, 21, saved),
];

/// Five tiles where the row holds them at their own widths, else four. Four that it does not
/// hold each take an even share of the row, and say what fits in it.
pub(super) fn tiles(cx: &Cx<'_>, rows: &[Row], sums: &Result<Sums, Gap>) -> Vec<Tile> {
    let widths = |parts: &[(&str, u16, Tell)]| parts.iter().map(|part| part.1).collect::<Vec<_>>();
    let parts = match () {
        () if cx.tiles_hold(&widths(WIDE)) => WIDE.to_vec(),
        () if cx.tiles_hold(&widths(SMALL)) => SMALL.to_vec(),
        () => {
            let room = u16::try_from(cx.tile_room(4)).unwrap_or(u16::MAX) + 2;
            let even = |&(label, _, tell): &(&'static str, u16, Tell)| (label, room, tell);
            SMALL.iter().map(even).collect()
        }
    };
    pages::tiles(cx, rows, sums, &parts)
}

fn usual(cx: &Cx<'_>, _: &[Row], sums: &Sums, room: usize) -> Told {
    let Some(usual) = sums.usual else {
        let value = match sums.runs {
            0 => Line::from(dash(cx.theme)),
            n => Line::raw(count(n as u64, "run", "runs")),
        };
        return (
            value,
            Line::raw(fitting(&["3 make a usual one", "needs 3 runs"], room)),
        );
    };
    // Only the time, without a mark: a change of what was run is no change of speed.
    let before = match (sums.before, sums.runs_before, sums.before_counted) {
        (Some(before), ..) => format!("was {}", fmt::took(before)),
        (None, 0, true) => "none".into(),
        (None, 0, false) => "not counted".into(),
        (None, _, true) => "too few".into(),
        (None, _, false) => "too few counted".into(),
    };
    let texts = [
        format!("{before} {}", cx.scope.range.before_name()),
        format!("{before} before"),
        before,
    ];
    (
        Line::raw(fmt::took(usual)),
        Line::raw(fitting(&texts, room)),
    )
}

/// Which targets got slower. A change under a second is named in the list and gets no mark.
fn slower(cx: &Cx<'_>, rows: &[Row], _: &Sums, room: usize) -> Told {
    let t = cx.theme;
    let slower = rows.iter().filter_map(|row| match row.speed.change {
        Change::Slower { by, .. } => Some((by, row)),
        _ => None,
    });
    let mut slower: Vec<(u64, &Row)> = slower.collect();
    if !slower.is_empty() {
        // The largest rise first, because not all names can fit.
        slower.sort_by_key(|(by, _)| std::cmp::Reverse(*by));
        let value = format!("▲ {}", count(slower.len() as u64, "target", "targets"));
        let one_project = cx.scope.project.is_some();
        let names = slower.iter().map(|(_, row)| name(row, one_project));
        let mut texts = some(&names.collect::<Vec<_>>());
        // Names too long for the tile give way to their targets, and then to the list's marks.
        let (_, first) = slower[0];
        texts.push(match slower.len() {
            1 => first.speed.target.clone(),
            n => format!("{} +{}", first.speed.target, n - 1),
        });
        texts.extend(["▲ in the list".into(), "see the list".into()]);
        let names = fitting(&texts, room);
        return (Line::from(t.span(Role::Warn, value)), Line::raw(names));
    }
    let compared = |r: &&Row| r.speed.change != Change::Unknown;
    let value = match rows.iter().filter(compared).count() as u64 {
        0 => {
            return (
                Line::from(dash(t)),
                Line::raw(fitting(&["nothing to compare", "none before"], room)),
            );
        }
        n => fitting(
            &[
                format!("of {} compared", count(n, "target", "targets")),
                format!("of {n} compared"),
            ],
            room,
        ),
    };
    let words = fitting(
        &["none by 1s or more", "none by 1s", "none"],
        room.saturating_sub(2),
    );
    let none = vec![t.span(Role::Ok, "✓ "), Span::raw(words)];
    (Line::from(none), Line::raw(value))
}

/// As many names as fit, and how many more there are.
fn some(names: &[String]) -> Vec<String> {
    let some = |shown: usize| match names.len() - shown {
        0 => names.join(", "),
        more => format!("{} and {more} more", names[..shown].join(", ")),
    };
    // More than four can never fit in a tile.
    let mut texts: Vec<String> = (1..=names.len().min(4)).rev().map(some).collect();
    if names.len() > 1 {
        texts.push(format!("{} +{}", names[0], names.len() - 1));
    }
    texts
}

/// `harbor api`, and one word when both are the same or the page shows one project.
fn name(row: &Row, one_project: bool) -> String {
    if one_project || row.project == row.speed.target {
        row.speed.target.clone()
    } else {
        format!("{} {}", row.project, row.speed.target)
    }
}

fn split(cx: &Cx<'_>, _: &[Row], sums: &Sums, room: usize) -> Told {
    let (t, p) = (cx.theme, &sums.parts);
    let parts = [p.built_ms, p.tested_ms, p.ready_ms + p.finished_ms];
    let pct = fmt::share_out(&parts, 100);
    let (built, tested, other) = (pct[0], pct[1], pct[2]);
    let unknown = sums.parts_unknown;
    if built + tested + other == 0 {
        let word = match unknown {
            0 => dash(t),
            _ => t.span(Role::Dim, fmt::UNKNOWN),
        };
        return (Line::from(word), Line::default());
    }
    // The long words need the room of `40% testing, 4% other`.
    let compact = room < 21;
    // A plain command does not say when it builds, so 0% would claim too much.
    let value = match (built, compact) {
        (0, true) => format!("{tested}% test"),
        (0, false) => format!("{tested}% testing"),
        (_, true) => format!("{built}%, {tested}%"),
        (_, false) => format!("{built}% building"),
    };
    let missing = [
        format!("{} could not say", count(unknown, "run", "runs")),
        format!("{unknown} unknown"),
    ];
    let context = match (unknown, built, compact) {
        (1.., ..) => fitting(&missing, room),
        (_, 0, _) => fitting(&["no build named", "no build"], room),
        (.., true) => format!("{other}% other"),
        (.., false) => format!("{tested}% testing, {other}% other"),
    };
    (Line::raw(value), Line::raw(context))
}

fn threads(cx: &Cx<'_>, _: &[Row], sums: &Sums, room: usize) -> Told {
    let busy = threads_busy(&sums.totals, &sums.parts, sums.parts_unknown);
    let missing = sums.totals.cpu_ms.missing;
    if busy == Ratio::Unknown {
        if sums.totals.runs == 0 {
            return (Line::from(dash(cx.theme)), Line::default());
        }
        let why = match (sums.parts_unknown, missing) {
            (0, 0) => String::new(),
            (0, n) => say::unmeasured(n, room),
            // Both sums miss some, and nothing says that they miss the same ones.
            (n, _) => format!("{} not measured", count(n, "run", "runs")),
        };
        let word = cx.theme.span(Role::Dim, fmt::UNKNOWN);
        return (Line::from(word), Line::raw(fmt::fit(&why, room)));
    }
    let mut value = busy.show(fmt::threads);
    if let Ok(machine) = cx.machine() {
        value.push_str(&format!(" of {}", machine.threads));
    }
    let context = match missing {
        0 => "while a run works".to_owned(),
        n => say::unmeasured(n, room),
    };
    (Line::raw(value), Line::raw(context))
}

/// Not a shorter run: targets run side by side.
const REUSED: &str = "Tests not repeated";

fn saved(cx: &Cx<'_>, _: &[Row], sums: &Sums, room: usize) -> Told {
    let (saved, reused) = (&sums.totals.saved_ms, sums.totals.reused);
    if reused == 0 {
        return (Line::raw("none"), Line::default());
    }
    let passes = count(reused, "pass", "passes");
    let (value, _) = say::sum(cx.theme, saved, fmt::took, room, String::new);
    let texts = [format!("from {passes}"), passes];
    (value, Line::raw(fitting(&texts, room)))
}
