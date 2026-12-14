//! Improve: what to change first, what it would save, and how to find out that it is right.

mod cells;
mod detail;
mod explain;
pub(crate) mod rules;
#[cfg(test)]
mod tests;
mod tiles;

use crate::cx::{Cx, Gap, Width};
use crate::pages::{
    Column, Copied, Detail, Enter, Fixed, Item, Page, PageModel, Room, RowKey, Section, Sort, Tile,
    Val, tiles,
};
use crate::say;
use crate::theme::Role;
use crate::widgets::{dash, dotted, wrapped};
use cells::{evidence, place};
use ratatui::text::Line;
use rules::{Suggestion, Week, reuse};

struct Improve {
    rows: Vec<Suggestion>,
    tiles: Vec<Tile>,
    /// The projects without stored suggestions, or why none could be read.
    missing: Result<Vec<String>, Gap>,
    /// What stands in place of the table.
    empty: Vec<Line<'static>>,
}

const SORTS: &[Sort] = &[Sort::up("Where"), Sort::down(TIME), Sort::down(DISK)];
const TIME: &str = "Time a day";
const DISK: &str = "Disk a day";

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let week = Week::of(cx);
    let rows = week.as_ref().map(rules::suggestions).unwrap_or_default();
    let fixed = Fixed {
        items: rows.iter().map(item).collect(),
        sorts: SORTS,
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    let improve = Improve {
        tiles: tiles(cx, &rows, &week, &tiles::parts(cx)),
        empty: match &week {
            Ok(week) => nothing(cx, week),
            Err(gap) => say::unread(cx, gap),
        },
        missing: week.map_or(Ok(Vec::new()), |week| week.missing),
        rows,
    };
    (fixed, Box::new(improve))
}

/// Nothing was found, and what was not read and may hide something.
fn nothing(cx: &Cx<'_>, week: &Week<'_>) -> Vec<Line<'static>> {
    let parts = [
        ("each project's own analysis", cx.insights().err()),
        ("the build folders", cx.builds().err()),
        ("what runs now", cx.queue().err()),
        ("the settings", cx.config().err()),
    ];
    let unread = parts.into_iter().filter_map(|(what, gap)| match gap? {
        Gap::Nothing(_) => None,
        gap => Some(format!("{what} ({})", gap.why())),
    });
    let unread: Vec<String> = unread.collect();
    let text = match () {
        () if week.ran() == 0 => {
            "Nothing ran in the last 7 days. Start a run in a project with fastgate run.".into()
        }
        () if unread.is_empty() => "Nothing to change was found in the last 7 days.".into(),
        () => format!(
            "Nothing to change was found so far. Not read: {}.",
            say::list(&unread)
        ),
    };
    wrapped(cx.theme, Role::Text, &text, cx.wide.clamp(20, 76))
}

fn item(s: &Suggestion) -> Item {
    let num = |n: Option<u64>| n.map_or(Val::Missing, Val::Num);
    Item {
        key: s.key.clone(),
        group: 0,
        find: format!("{} {} {}", s.change, s.place, s.evidence.word()).to_lowercase(),
        vals: vec![
            Val::Text(s.place.clone()),
            num(s.saves.time),
            num(s.saves.bytes.or(s.saves.once)),
        ],
    }
}

impl PageModel for Improve {
    fn tiles(&self, _: &Cx<'_>) -> Vec<Tile> {
        self.tiles.clone()
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        let title = Some("Suggestions".to_owned());
        let mut columns = vec![Column::right("#", 2), Column::rest("Change")];
        if cx.narrow() {
            // Beside the detail, which says where, what each day saves and how sure it is.
            columns.push(Column::right("Saves", 10));
            return vec![Section::new(title, true, columns)];
        }
        columns.extend(match cx.width {
            Width::Compact => vec![
                Column::left("Where", 14),
                Column::right(TIME, 10),
                Column::right(DISK, 10),
            ],
            Width::Full => vec![
                Column::left("Where", 21),
                Column::left(TIME, 20),
                Column::left(DISK, 17),
                Column::left("Evidence", 8),
            ],
            Width::Wide => vec![
                Column::left("Where", 24),
                Column::left(TIME, 20),
                Column::left(DISK, 17),
                Column::left("Evidence", 8),
                Column::left("First step", 40),
            ],
        });
        vec![Section::new(title, true, columns)]
    }

    fn row(&self, cx: &Cx<'_>, at: usize, widths: &[u16]) -> Vec<Line<'static>> {
        let s = &self.rows[at];
        let width = |i: usize| widths.get(i).copied().unwrap_or(0);
        let rank = Line::from(cx.theme.span(Role::Dim, (at + 1).to_string()));
        if cx.narrow() {
            return vec![
                rank,
                Line::raw(s.change.clone()),
                self.saves(cx, s, width(2)),
            ];
        }
        let mut cells = vec![
            rank,
            Line::raw(s.change.clone()),
            match &s.unit {
                Some(unit) => {
                    let dot = Some(cx.theme.project(&unit.project));
                    dotted(dot, place(s, width(2).saturating_sub(2)))
                }
                None => Line::raw(place(s, width(2))),
            },
            self.time(cx, s, width(3)),
            self.written(cx, s, width(4)),
        ];
        if cx.width != Width::Compact {
            cells.push(evidence(cx, s.evidence));
        }
        if cx.width == Width::Wide {
            let command = s.first.as_ref().map(|first| first.command.clone());
            let folder = || s.folder.as_deref().map(|path| cx.facts.names.path(path));
            let first = s.add.as_ref().map(|_| reuse::LINE.to_owned());
            let first = first.or(command).or_else(folder);
            cells.push(first.map_or_else(|| Line::from(dash(cx.theme)), Line::raw));
        }
        cells
    }

    fn empty(&self, _: &Cx<'_>) -> Vec<Line<'static>> {
        self.empty.clone()
    }

    /// The line that said what the numbers are stands at the top, then what a narrow list
    /// leaves out.
    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        let s = &self.rows[at];
        let mut first = Vec::new();
        if let Some(intro) = explain::intro(&self.missing, true) {
            first.extend(wrapped(cx.theme, Role::Dim, &intro, room.width));
        }
        if cx.narrow() {
            first.extend(Self::beside(cx, s));
        }
        detail::of(cx, (at + 1, s), first, room)
    }

    /// Speed's row of the same target, when the days chosen there hold a run of it.
    fn enter(&self, cx: &Cx<'_>, at: Option<usize>) -> Enter {
        let unit = at.and_then(|at| self.rows[at].unit.as_ref());
        let (Some(unit), Ok(c)) = (unit, cx.commands()) else {
            return Enter::Nothing;
        };
        let w = cx.scope.range.window();
        let ran = c.targets.iter().any(|d| {
            let same = d.project == unit.project && d.kind == unit.kind && d.target == unit.target;
            same && w.holds(d.age) && d.runs + d.reused > 0
        });
        if !ran {
            return Enter::Nothing;
        }
        Enter::Go {
            page: Page::Speed,
            project: cx.scope.project.clone(),
            find: String::new(),
            row: Some(RowKey::target(&unit.project, &unit.kind, &unit.target)),
        }
    }

    fn copy(&self, _: &Cx<'_>, at: usize) -> Copied {
        let s = &self.rows[at];
        match (&s.first, &s.folder) {
            (Some(first), _) => Copied::Text {
                text: first.command.clone(),
                folder: first.folder.clone(),
                note: s
                    .add
                    .as_ref()
                    .map(|under| format!("First add {} {under}.", reuse::LINE)),
            },
            (None, Some(folder)) => Copied::Text {
                text: folder.clone(),
                folder: None,
                note: s.careful.map(|(danger, _)| danger.to_owned()),
            },
            (None, None) => {
                Copied::Nothing("No command looks into this. Speed shows how it changed.".into())
            }
        }
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        explain::of(cx, at.map(|at| &self.rows[at]), &self.missing)
    }
}
