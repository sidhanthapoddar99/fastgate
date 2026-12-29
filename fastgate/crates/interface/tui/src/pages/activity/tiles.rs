//! The key numbers of the days in view, each against the same days before: runs, tests run, the
//! time spent, the threads kept busy and what reuse saved.

use super::say::hours;
use super::sums::Sums;
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::model::look::{Days, Measure};
use crate::pages::{Tile, Told};
use crate::say::fitting;
use crate::theme::Role;
use ratatui::text::{Line, Span};

/// What the tiles are made of.
pub(super) struct Numbers<'a> {
    pub(super) days: Days,
    pub(super) now: &'a Sums,
    /// The same number of days before, when the store keeps all of them.
    pub(super) before: Option<&'a Sums>,
    pub(super) oldest: Option<u32>,
    pub(super) kept: bool,
}

pub(super) fn tiles(cx: &Cx<'_>, data: &Numbers<'_>) -> Vec<Tile> {
    let mut told: Vec<(&str, Told)> = vec![
        ("Runs", runs(cx, data)),
        ("Tests run", tests(cx, data)),
        ("Time spent", time(cx, data)),
        ("Threads busy", threads(cx, data)),
    ];
    if cx.page != Width::Compact {
        told.push(("Saved by reuse", saved(cx, data.now)));
    }
    told.into_iter()
        .map(|(label, (value, context))| Tile {
            label: label.into(),
            value,
            context,
        })
        .collect()
}

/// `▲ 12 on the week before`, `≈ the week before`, or why there is nothing to compare with.
fn against(
    cx: &Cx<'_>,
    data: &Numbers<'_>,
    of: impl Fn(&Sums) -> Option<u64>,
    say: impl Fn(u64) -> String,
) -> Line<'static> {
    let t = cx.theme;
    let before = data.days.before_name();
    let (Some(now), Some(then)) = (of(data.now), data.before.and_then(&of)) else {
        let words = match (data.before, data.oldest) {
            (Some(_), _) => vec!["unknown before".to_owned(), "? before".into()],
            // The days are counted by the local time, so without it nobody knows which are kept.
            (None, None) if data.kept => vec![
                format!("{before}: unknown"),
                "before unknown".into(),
                "was unknown".into(),
            ],
            (None, _) => vec![
                format!("{before}: not kept"),
                "no days before".into(),
                "none before".into(),
            ],
        };
        return Line::from(t.span(Role::Dim, fitting(&words, tile_room(cx))));
    };
    let words = match now.cmp(&then) {
        std::cmp::Ordering::Equal => vec![format!("= {before}"), "= before".into()],
        std::cmp::Ordering::Greater => {
            let by = say(now - then);
            vec![format!("▲ {by} on {before}"), format!("▲ {by}")]
        }
        std::cmp::Ordering::Less => {
            let by = say(then - now);
            vec![format!("▼ {by} on {before}"), format!("▼ {by}")]
        }
    };
    Line::from(t.span(Role::Dim, fitting(&words, tile_room(cx))))
}

/// The cells inside a tile at this width.
fn tile_room(cx: &Cx<'_>) -> usize {
    cx.tile_room(if cx.page == Width::Compact { 4 } else { 5 })
}

fn runs(cx: &Cx<'_>, data: &Numbers<'_>) -> Told {
    let value = Line::raw(fmt::number(data.now.runs));
    (value, against(cx, data, |s| Some(s.runs), fmt::number))
}

fn tests(cx: &Cx<'_>, data: &Numbers<'_>) -> Told {
    let t = cx.theme;
    let value = match data.now.value(Measure::Tests) {
        Some(n) => Line::raw(fmt::number(n)),
        None => Line::from(t.span(Role::Dim, fmt::UNKNOWN)),
    };
    (
        value,
        against(cx, data, |s| s.value(Measure::Tests), fmt::number),
    )
}

fn time(cx: &Cx<'_>, data: &Numbers<'_>) -> Told {
    let value = Line::raw(fmt::took(data.now.whole_ms));
    (value, against(cx, data, |s| Some(s.whole_ms), fmt::took))
}

/// The threads kept busy on average while runs ran, against the machine's.
fn threads(cx: &Cx<'_>, data: &Numbers<'_>) -> Told {
    let t = cx.theme;
    let Some(cores) = data.now.cores() else {
        return (
            Line::from(t.span(Role::Dim, fmt::UNKNOWN)),
            Line::from(t.span(
                Role::Dim,
                fitting(&["no processor time kept", "not kept"], tile_room(cx)),
            )),
        );
    };
    let value = match cx.machine().ok().map(|machine| machine.threads) {
        Some(all) => format!("{cores:.1} of {all}"),
        None => format!("{cores:.1}"),
    };
    let cpu = hours(data.now.cpu_ms);
    let words = [format!("{cpu} of processor"), cpu];
    (
        Line::raw(value),
        Line::from(t.span(Role::Dim, fitting(&words, tile_room(cx)))),
    )
}

fn saved(cx: &Cx<'_>, now: &Sums) -> Told {
    let t = cx.theme;
    let mut value = Line::raw(fmt::took(now.saved_ms));
    if now.saved_unknown > 0 {
        value.push_span(Span::raw("+"));
    }
    let passes = fmt::count(now.reused, "pass", "passes");
    let words = [format!("by {passes} reused"), passes];
    (
        value,
        Line::from(t.span(Role::Dim, fitting(&words, tile_room(cx)))),
    )
}
