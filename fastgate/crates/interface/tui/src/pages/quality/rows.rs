//! One row per ranked file or pair. Keep the end of each path where space is short.

use super::{Report, TOP, Tab};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Column, Drawn, Item, RowKey, Section};
use crate::say::tail;
use crate::theme::Role;
use fastgate_quality::{Code, Pair};
use ratatui::text::{Line, Span};

pub(super) fn items(tab: Tab, code: &Code) -> Vec<Item> {
    let item = |key, text: &str| Item {
        key: RowKey(key),
        group: 0,
        find: text.to_lowercase(),
        vals: Vec::new(),
    };
    match tab {
        Tab::HardPlaces => code
            .places
            .iter()
            .take(TOP)
            .map(|p| item(format!("place:{}", p.path), &p.path))
            .collect(),
        Tab::Together => code
            .pairs
            .iter()
            .take(TOP)
            .map(|pair| {
                let [a, b] = &pair.paths;
                item(format!("pair:{}:{a}{b}", a.len()), &format!("{a} {b}"))
            })
            .collect(),
    }
}

const FILE: &str = "File";
const LINES: &str = "Lines";
const CHANGED: &str = "Changed";
const GREW: &str = "Grew";
const WAIT: &str = "An edit waits";
const BOTH: &str = "Together";
const FIRST: &str = "First file";
const SECOND: &str = "Second file";

pub(super) fn section(cx: &Cx<'_>) -> Section {
    let (title, columns) = match cx.scope.code_tab {
        Tab::HardPlaces => {
            let wait = if cx.list < 80 {
                Column::right(WAIT, 8).headed("Wait")
            } else {
                Column::right(WAIT, 13)
            };
            let columns = vec![
                Column::rest(FILE),
                Column::right(LINES, 7),
                Column::right(CHANGED, 8),
                Column::right(GREW, 8),
                wait,
            ];
            ("Start here", columns)
        }
        Tab::Together => {
            let half = cx
                .list
                .saturating_sub(18 + 2 * crate::shell::layout::gap(cx.list))
                / 2;
            let columns = vec![
                Column::left(BOTH, 18),
                Column::left(FIRST, half),
                Column::rest(SECOND),
            ];
            ("Changed together in different parts", columns)
        }
    };
    Section::new(Some(title.to_owned()), true, columns)
}

pub(super) fn growth(n: i64) -> String {
    let sign = if n < 0 { "-" } else { "+" };
    format!("{sign}{}", fmt::number(n.unsigned_abs()))
}

pub(super) fn measured(cx: &Cx<'_>, value: Option<String>) -> Span<'static> {
    match value {
        Some(value) => Span::raw(value),
        None => cx.theme.span(Role::Dim, fmt::UNKNOWN),
    }
}

pub(super) fn times(pair: &Pair) -> String {
    let changes = fmt::count(pair.of() as u64, "time", "times");
    format!("{} of {changes}", fmt::number(pair.together as u64))
}

pub(super) fn path(text: &str, width: u16) -> String {
    tail(&crate::clean::text(text), width.into())
}

pub(super) fn draw(
    cx: &Cx<'_>,
    report: &Report<'_>,
    at: usize,
    drawn: Drawn<'_>,
) -> Vec<Line<'static>> {
    match cx.scope.code_tab {
        Tab::HardPlaces => {
            let p = &report.code.places[at];
            drawn.row(|column, width| match column {
                FILE => Line::raw(path(&p.path, width)),
                LINES => Line::raw(fmt::number(p.lines)),
                CHANGED => Line::raw(format!("{}×", fmt::number(p.changes as u64))),
                GREW => Line::from(measured(cx, p.grew().map(growth))),
                _ => Line::from(measured(cx, report.wait(p))),
            })
        }
        Tab::Together => {
            let pair = &report.code.pairs[at];
            drawn.row(|column, width| match column {
                BOTH => Line::raw(times(pair)),
                FIRST => Line::raw(path(&pair.paths[0], width)),
                _ => Line::raw(path(&pair.paths[1], width)),
            })
        }
    }
}
