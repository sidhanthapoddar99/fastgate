//! Disk: which project writes how much, how that stands against the whole disk, and which build
//! folders nobody uses.

mod build;
mod chart;
mod columns;
mod detail;
mod explain;
pub(crate) mod folders;
mod life;
mod rows;
#[cfg(test)]
mod tests;
mod tiles;

use crate::cx::{Cx, Gap, Width};
use crate::fmt;
use crate::model::sum::Ratio;
use crate::pages::{
    Copied, Detail, Enter, Fixed, Item, Page, PageModel, Room, RowKey, Section, Tile, Val,
};
use crate::say;
use crate::theme::Role;
use crate::widgets::bar::bar;
use crate::widgets::filled;
use ratatui::text::{Line, Span};
use rows::{Amount, Row, What, place, together};

struct Disk {
    rows: Vec<Row>,
    /// Why there is no row, when that is not known to be nothing.
    gap: Option<Gap>,
}

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let (rows, gap) = match build::rows(cx) {
        Ok(rows) => (rows, None),
        Err(gap) => (Vec::new(), Some(gap)),
    };
    let fixed = Fixed {
        items: rows.iter().map(item).collect(),
        sorts: columns::SORTS,
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    (fixed, Box::new(Disk { rows, gap }))
}

fn item(row: &Row) -> Item {
    let (key, group) = match &row.what {
        What::Project(id) => (format!("project:{id}"), 0),
        What::Nobody => ("folders:".into(), 0),
        // Rows without a value are sorted by their keys, so these stay in this order.
        What::Others(_) => ("total:1".into(), 1),
        What::Rest => ("total:2".into(), 1),
        What::Whole => ("total:3".into(), 1),
    };
    let num = |n: Option<u64>| n.map_or(Val::Missing, Val::Num);
    let a_run = match row.a_run {
        Ratio::Exact(v) | Ratio::AtLeast(v) | Ratio::AtMost(v) => Some(v as u64),
        Ratio::Unknown => None,
    };
    let mut vals = vec![Val::Text(row.name.clone())];
    vals.extend(row.wrote.iter().map(|a| num(a.bytes())));
    vals.extend([num(a_run), num(row.folders.bytes())]);
    if group == 1 {
        vals.fill(Val::Missing);
    }
    let wrote = row.targets.iter().chain(&row.trees).map(|(name, _)| name);
    let words: Vec<&str> = wrote
        .chain(row.held.iter().map(|(name, _)| name))
        .map(String::as_str)
        .collect();
    Item {
        key: RowKey(key),
        group,
        find: format!("{} {}", row.name, words.join(" ")).to_lowercase(),
        vals,
    }
}

fn a_run(row: &Row) -> String {
    let each = row.a_run.cell(|bytes| fmt::disk(bytes as u64));
    match row.runs {
        None | Some(0) => "—".into(),
        _ => each.unwrap_or_else(|| fmt::UNKNOWN.into()),
    }
}

/// A number in the colour of what it says: what is not known, or does not exist, is dim.
fn cell(cx: &Cx<'_>, text: String) -> Line<'static> {
    let dim = text == fmt::UNKNOWN || text == "—";
    let role = if dim { Role::Dim } else { Role::Text };
    Line::from(cx.theme.span(role, text))
}

/// The bar and the percent beside it.
fn share(cx: &Cx<'_>, row: &Row, width: u16) -> Line<'static> {
    const NUMBER: u16 = 5;
    let blank = || Line::raw(" ".repeat(usize::from(width)));
    if row.what == What::Whole || matches!(row.wrote[place(cx.scope.range)], Amount::Not) {
        return blank();
    }
    let (part, text) = match &row.share {
        Ok((bytes, whole)) => {
            let floor = matches!(&row.wrote[place(cx.scope.range)], Amount::Of(s) if !s.exact());
            let text = match floor {
                true => fmt::percent_least(*bytes, *whole).map(|text| text + "+"),
                false => fmt::percent(*bytes, *whole),
            };
            let part = *bytes as f64 / *whole as f64;
            (Some(part), text.unwrap_or_default())
        }
        Err(_) => (None, String::new()),
    };
    let mut line = Line::from(bar(cx.theme, part, width.saturating_sub(NUMBER)));
    let number = filled(Line::raw(text), NUMBER, crate::pages::Side::Right);
    line.spans.extend(number.spans);
    line
}

impl PageModel for Disk {
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        tiles::tiles(cx)
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        let section = |title: &str, head| Section::new(Some(title.into()), head, columns::all(cx));
        vec![section("Who wrote", true), section("This disk", false)]
    }

    fn row(&self, cx: &Cx<'_>, at: usize, widths: &[u16]) -> Vec<Line<'static>> {
        let row = &self.rows[at];
        let picked = place(cx.scope.range);
        let ranges = columns::shown(cx);
        // The range looked at stands out from the others, or the one that holds the same days.
        let bright = ranges.iter().rposition(|r| place(*r) <= picked);
        // A project has its dot; the other rows keep its place, so the names stand in one line.
        let dot = match &row.what {
            What::Project(id) => Some(cx.theme.project(id)),
            _ => None,
        };
        let mut cells = vec![crate::widgets::dotted(dot, row.name.clone())];
        for (i, range) in ranges.iter().enumerate() {
            let text = row.wrote[place(*range)].show();
            cells.push(match Some(i) == bright {
                true => cell(cx, text),
                false => Line::from(cx.theme.span(Role::Dim, text)),
            });
        }
        if cx.width != Width::Compact {
            let width = widths.get(cells.len()).copied().unwrap_or(0);
            cells.push(share(cx, row, width));
            cells.push(cell(cx, row.runs.map_or_else(|| "—".into(), fmt::number)));
        }
        cells.push(cell(cx, a_run(row)));
        cells.push(cell(cx, row.folders.show()));
        cells
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        match &self.gap {
            Some(gap) => say::unread(cx, gap),
            None => vec![
                Line::raw("No run has written anything yet."),
                Line::from(vec![
                    Span::raw("Start one in a project with  "),
                    Span::styled("fastgate run", cx.theme.bold()),
                ]),
            ],
        }
    }

    fn more(&self, cx: &Cx<'_>, hidden: &[usize]) -> String {
        let at = place(cx.scope.range);
        let sums = hidden
            .iter()
            .filter_map(|i| match &self.rows[*i].wrote[at] {
                Amount::Of(sum) => Some(*sum),
                _ => None,
            });
        format!(", {} together", together(sums).show(fmt::disk))
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        detail::of(cx, &self.rows[at], room)
    }

    fn enter(&self, _: &Cx<'_>, at: Option<usize>) -> Enter {
        match at.map(|at| &self.rows[at]) {
            // A project without a run in the range has nothing to show there.
            Some(row) if row.runs.is_some_and(|runs| runs > 0) => match &row.what {
                What::Project(id) => Enter::Go {
                    page: Page::Runs,
                    project: Some(id.clone()),
                    find: String::new(),
                    row: None,
                },
                _ => Enter::Nothing,
            },
            _ => Enter::Nothing,
        }
    }

    fn copy(&self, _: &Cx<'_>, _: usize) -> Copied {
        Copied::Text {
            text: "fastgate status --machine --disk".into(),
            folder: None,
            note: None,
        }
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        explain::of(cx, at.map(|at| &self.rows[at]))
    }
}
