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
mod saved;
#[cfg(test)]
mod tests;
mod tiles;

use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::pages::projects;
use crate::pages::{
    Copied, Detail, Drawn, Enter, Fixed, Item, Page, PageModel, Room, RowKey, Section, Tile, Val,
};
use crate::say;
use crate::theme::Role;
use crate::widgets::bar::bar;
use crate::widgets::filled;
use columns::SSD;
use ratatui::text::{Line, Span};
use rows::{Amount, Row, What, place, together};
use saved::Saved;
use tiles::storage;

struct Disk {
    rows: Vec<Row>,
    /// Why there is no row, when that is not known to be nothing.
    gap: Option<Gap>,
    /// `None`: nothing ran in these days, or nobody knows.
    saved: Option<Saved>,
}

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let (rows, gap) = match build::rows(cx) {
        Ok(rows) => (rows, None),
        Err(gap) => (Vec::new(), Some(gap)),
    };
    let one = cx.scope.opened();
    let fixed = Fixed {
        items: rows.iter().map(|row| item(row, one)).collect(),
        sorts: if one {
            columns::OPENED
        } else {
            columns::PROJECTS
        },
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    let saved = Saved::of(cx);
    (fixed, Box::new(Disk { rows, gap, saved }))
}

/// `one`: the page is in one project.
fn item(row: &Row, one: bool) -> Item {
    let (key, group) = match &row.what {
        What::Project(id) => (RowKey::opens(id).0, 0),
        What::Tree(path) => (format!("tree:{path}"), 0),
        What::Check { kind, target } => (format!("check:{kind}:{target}"), 1),
        What::Nobody => ("folders:".into(), 0),
        // Rows without a value are sorted by their keys, so these stay in this order.
        What::Rest => ("total:2".into(), 1),
        What::Whole => ("total:3".into(), 1),
    };
    let num = |n: Option<u64>| n.map_or(Val::Missing, Val::Num);
    let ranges = if one { 3 } else { 2 };
    let mut vals = vec![Val::Text(row.name.clone())];
    vals.extend(row.wrote[..ranges].iter().map(|a| num(a.bytes())));
    let count = if one {
        row.runs
    } else {
        Some(row.places() as u64)
    };
    vals.extend([num(count), num(row.folders.bytes())]);
    vals.extend(split(row));
    if matches!(row.what, What::Rest | What::Whole) {
        vals.fill(Val::Missing);
    }
    // A project is found by what is in it. In one, a row is found by its own name.
    let inside = if one { &[][..] } else { &row.targets };
    let wrote = inside.iter().chain(if one { &[][..] } else { &row.trees });
    let wrote = wrote.map(|(name, _)| name);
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

/// What the columns on where the bytes went are sorted by.
fn split(row: &Row) -> [Val; 4] {
    let bytes = row.bytes.unwrap_or_default();
    let share = bytes.cached().share();
    // Thousandths, as the share is given.
    let share = share.map(|share| (share * 1000.0).round() as u64);
    [
        bytes.written().told(),
        bytes.ram.told(),
        bytes.reused.told(),
        share,
    ]
    .map(|n| n.map_or(Val::Missing, Val::Num))
}

fn a_run(row: &Row) -> String {
    let each = row.a_run.cell(|bytes| fmt::disk(bytes as u64));
    match row.runs {
        None | Some(0) => "—".into(),
        _ => each.unwrap_or_else(|| fmt::UNKNOWN.into()),
    }
}

/// So many of them, or a dash for none.
fn count(n: u64) -> String {
    match n {
        0 => "—".into(),
        n => fmt::number(n),
    }
}

/// What the build folders hold, with a sign when nobody uses one of them.
fn held(cx: &Cx<'_>, row: &Row) -> Line<'static> {
    let size = row.folders.show();
    match row.held.iter().any(|(_, folder)| folder.idle.is_some()) {
        true => Line::from(cx.theme.span(Role::Warn, format!("! {size}"))),
        false => cell(cx, size),
    }
}

/// What went to the SSD in the range of this column, `bright` for the one in view, or the other
/// numbers on where the bytes went.
fn ssd(cx: &Cx<'_>, row: &Row, name: &str, bright: bool) -> Line<'static> {
    if let Some(text) = columns::split(row, name) {
        return cell(cx, text);
    }
    let at = SSD.iter().position(|range| *range == name);
    let text = at.map_or_else(String::new, |at| row.wrote[at].show());
    match bright {
        true => cell(cx, text),
        false => Line::from(cx.theme.span(Role::Dim, text)),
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
    if row.what == What::Whole || matches!(row.wrote[place(cx.range())], Amount::Not) {
        return blank();
    }
    let (part, text) = match &row.share {
        Ok((bytes, whole)) => {
            let floor = matches!(&row.wrote[place(cx.range())], Amount::Of(s) if !s.exact());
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
        tiles::tiles(cx, &self.rows)
    }

    fn over_rows(&self, cx: &Cx<'_>) -> [u16; 2] {
        let saved = self.saved.as_ref().filter(|_| !cx.short);
        saved.map_or([0; 2], |saved| saved.rows(cx))
    }

    fn over(&self, cx: &Cx<'_>, room: Room) -> Option<Detail> {
        Some(self.saved.as_ref()?.told(cx, room))
    }

    fn graph_rows(&self, cx: &Cx<'_>) -> u16 {
        // In a short window one line says the size and the space, and one what to do about it.
        if cx.short && cx.storage().is_some() {
            return 3 + u16::from(!storage::fine(cx));
        }
        // Its longest line wraps where the page is not wide.
        match (cx.storage(), cx.wide) {
            (None, _) => 4,
            (Some(_), 118..) => 6,
            (Some(_), 74..) => 7,
            (Some(_), _) => 8,
        }
    }

    fn graph(&self, cx: &Cx<'_>, room: Room, at: Option<usize>) -> Option<Detail> {
        // In a project the box is about it whatever row is selected.
        let row = at.or_else(|| (cx.scope.opened() && !self.rows.is_empty()).then_some(0));
        let stored = row.and_then(|i| self.rows[i].stored);
        Some(storage::summary(cx, room, stored))
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        let section = |title: &str, head, folders| {
            Section::new(Some(title.into()), head, columns::all(cx, folders))
        };
        if cx.scope.opened() {
            return vec![
                section("Worktrees", true, true),
                section("Checks", true, false),
            ];
        }
        let projects = self.rows.iter();
        let projects = projects.filter(|row| matches!(row.what, What::Project(_)));
        vec![
            Section {
                note: Some(projects::counted(cx, projects.count())),
                left_out: projects::left_out(cx),
                ..section("Projects", true, true)
            },
            section("This disk", false, true),
        ]
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        let row = &self.rows[at];
        // The range looked at stands out from the others, or the one that holds the same days.
        let near = &SSD[..=place(cx.range())];
        let bright = near.iter().rfind(|name| drawn.has(name));
        // A project has its dot; the other rows keep its place, so the names stand in one line.
        let dot = match &row.what {
            What::Project(id) => Some(cx.theme.project(id)),
            _ => None,
        };
        drawn.row(|name, width| match name {
            columns::WHO if cx.scope.opened() => Line::raw(row.name.clone()),
            columns::WHO => crate::widgets::dotted(dot, row.name.clone()),
            "Share" => share(cx, row, width),
            columns::TREES => cell(cx, count(row.places() as u64)),
            columns::RAN => cell(cx, count(row.runs.unwrap_or(0))),
            columns::EACH => cell(cx, a_run(row)),
            columns::REUSES => cell(cx, count(row.reused)),
            columns::FOLDERS => held(cx, row),
            name => ssd(cx, row, name, bright == Some(&name)),
        })
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        match &self.gap {
            Some(gap) => say::unread(cx, gap),
            None => {
                if let Some(said) = projects::all_temporary(cx).filter(|_| !cx.scope.opened()) {
                    return crate::widgets::wrapped(cx.theme, Role::Text, &said, 76);
                }
                vec![
                    Line::raw("No run has written anything yet."),
                    Line::from(vec![
                        Span::raw("Start one in a project with  "),
                        Span::styled("fastgate run", cx.theme.bold()),
                    ]),
                ]
            }
        }
    }

    fn more(&self, cx: &Cx<'_>, hidden: &[usize]) -> String {
        let at = place(cx.range());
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

    fn enter(&self, cx: &Cx<'_>, at: Option<usize>) -> Enter {
        let Some(row) = at.map(|at| &self.rows[at]) else {
            return Enter::Nothing;
        };
        let find = match &row.what {
            What::Project(id) => return Enter::Project(id.clone()),
            What::Tree(_) => row.name.clone(),
            What::Check { target, .. } => target.clone(),
            What::Nobody | What::Rest | What::Whole => return Enter::Nothing,
        };
        // Without a run in these days there is nothing to show.
        match row.runs {
            Some(1..) => Enter::Go {
                page: Page::Runs,
                project: cx.scope.project().map(str::to_owned),
                find,
                row: None,
            },
            _ => Enter::Nothing,
        }
    }

    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied {
        let project = self.rows[at]
            .stored
            .and_then(|i| cx.storage()?.projects.get(i));
        let Some(command) = storage::command(cx, project) else {
            return Copied::Nothing(storage::FINE.into());
        };
        Copied::Text {
            text: command.into(),
            folder: None,
            note: None,
        }
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        explain::of(cx, at.map(|at| &self.rows[at]))
    }
}
