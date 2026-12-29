//! The projects on Improve: how much there is to change in each, and the change that wins the most.

use super::{Row, Table, Who, ranked, shown};
use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::pages::improve::{Every, Open};
use crate::pages::projects::detail::Part;
use crate::pages::{Column, Side, Sort, Tile, Val};
use crate::theme::Role;
use crate::widgets::{cut, dash, filled};
use ratatui::text::{Line, Span};
use std::cmp::Reverse;
use std::collections::BTreeMap;

pub(super) struct Improve;

#[derive(Default)]
pub(super) struct Of {
    /// The one that wins the most time first.
    open: Vec<Open>,
    /// Its runs are still being read, so there may be more.
    reading: bool,
}

const OPEN: &str = "Open";
const BEST: &str = "Best gain";
const SURE: &str = "Sure";
const FIRST: &str = "What to change first";

/// The cells of a gain.
const GAIN: u16 = 10;
/// More of them than this no person reads in a list of projects.
const MOST: usize = 12;

impl Table for Improve {
    type Of = Of;
    type Sums = Every;

    fn sorts() -> &'static [Sort] {
        const SORTS: &[Sort] = &[Sort::up(super::PROJECT), Sort::down(OPEN), Sort::down(BEST)];
        SORTS
    }

    fn words() -> &'static [(&'static str, &'static str)] {
        &[
            (
                OPEN,
                "How many suggestions nobody followed yet. What the project's own list leaves out \
                 at first is not counted.",
            ),
            (
                BEST,
                "How much of the time from command to verdict the best single change can win back, \
                 added up over the runs of the last 7 days. For a build folder it is the room that \
                 it gives back once.",
            ),
            (
                SURE,
                "Measured: so much time went there. At most: no change to it wins more. Likely: \
                 worked out from records that do not say it themselves.",
            ),
        ]
    }

    fn about() -> &'static str {
        "Every project with what there is to change in it, the one where a change wins the most \
         time first. Enter opens a project with each suggestion."
    }

    fn read(cx: &Cx<'_>) -> (Vec<Row<Of>>, Every) {
        let mut every = Every::read(cx);
        let reading = every.gap == Some(Gap::Reading);
        let mut by: BTreeMap<Option<String>, Vec<Open>> = BTreeMap::new();
        for open in std::mem::take(&mut every.open) {
            by.entry(open.project.clone()).or_default().push(open);
        }
        let mut rows: Vec<Row<Of>> = shown(cx)
            .map(|id| {
                let open = by.remove(&Some(id.clone())).unwrap_or_default();
                let of = Of { open, reading };
                row(Who::Project(id.clone()), cx, of)
            })
            .collect();
        let best = |row: &Row<Of>| row.of.open.first().and_then(|open| open.time_ms);
        rows.sort_by_key(|row| Reverse((best(row), row.of.open.len())));
        // A build folder of no project that is known is said here, because no project lists it.
        let nobody = by.remove(&None).map(|open| Of {
            open,
            reading: false,
        });
        rows.extend(nobody.map(|of| row(Who::Nobody, cx, of)));
        (rows, every)
    }

    fn tiles(cx: &Cx<'_>, every: &Every) -> Vec<Tile> {
        every.numbers(cx)
    }

    fn sections(_: &Cx<'_>, _: &[Row<Of>], cells: u16) -> Vec<(&'static str, Vec<Column>)> {
        let columns = [
            (0, Column::right(OPEN, 5)),
            (0, Column::right(BEST, GAIN)),
            (1, Column::left(SURE, 8)),
            (0, Column::rest(FIRST)),
        ];
        vec![("Projects", ranked(&columns, 24, cells))]
    }

    fn cell(cx: &Cx<'_>, of: &Of, column: &str, cells: u16) -> Line<'static> {
        let t = cx.theme;
        let Some(first) = of.open.first() else {
            return match of.reading && column == BEST {
                true => Line::from(t.span(Role::Dim, "reading…")),
                false => Line::from(dash(t)),
            };
        };
        match column {
            OPEN => Line::raw(fmt::number(of.open.len() as u64)),
            BEST => first.wins.line(cx, cells),
            SURE => match first.sure {
                Some(word) => Line::from(t.span(Role::Dim, word)),
                None => Line::from(dash(t)),
            },
            _ => Line::raw(fmt::fit(&first.title, cells.into())),
        }
    }

    /// The suggestions, the one that wins the most time first.
    fn part(cx: &Cx<'_>, of: &Of, width: u16) -> Option<Part> {
        let t = cx.theme;
        let line = |open: &Open| {
            let mut line = filled(open.wins.line(cx, GAIN), GAIN, Side::Right);
            line.push_span(Span::raw(format!("  {}", open.title)));
            cut(line, width)
        };
        let mut lines: Vec<Line<'static>> = of.open.iter().take(MOST).map(line).collect();
        let more = of.open.len().saturating_sub(MOST);
        if more > 0 {
            lines.push(Line::from(t.span(Role::Dim, format!("{more} more"))));
        }
        if lines.is_empty() {
            let word = if of.reading { "reading…" } else { "nothing" };
            lines.push(Line::from(t.span(Role::Dim, word)));
        }
        Some(("To change", lines))
    }

    fn explain(cx: &Cx<'_>, every: &Every) -> Vec<(String, String)> {
        every.explain(cx)
    }
}

fn row(who: Who, cx: &Cx<'_>, of: Of) -> Row<Of> {
    let num = |n: Option<u64>| n.map_or(Val::Missing, Val::Num);
    let count = Some(of.open.len() as u64).filter(|n| *n > 0);
    let vals = vec![
        Val::Text(who.name(cx).to_lowercase()),
        num(count),
        num(of.open.first().and_then(|open| open.time_ms)),
    ];
    Row {
        who,
        group: 0,
        vals,
        of,
    }
}
