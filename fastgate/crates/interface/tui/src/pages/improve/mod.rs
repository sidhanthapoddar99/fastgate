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
    Column, Copied, Detail, Enter, Fixed, Item, Mark, Page, PageModel, Room, RowKey, Section, Sort,
    Tile, Val, tiles,
};
use crate::say;
use crate::theme::Role;
use crate::widgets::{dash, wrapped};
use cells::evidence;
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

const SORTS: &[Sort] = &[
    Sort::up(PROJECT),
    Sort::down(TIME),
    Sort::down(DISK),
    Sort::up(STATUS),
];
const PROJECT: &str = "Project";
const STATUS: &str = "Status";
const TIME: &str = "Time a day";
const TEST: &str = "Test";
const SUGGESTION: &str = "Suggestion";
const SEEN: &str = "Seen";
const EVIDENCE: &str = "Evidence";
/// From this many cells inside the list, what each saves a day has its bar.
const SAVES_ROOM: u16 = 170;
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

/// The columns for the room the list has: what to change and its status first, then the place,
/// how often it was seen and how sure it is, then what it saves a day.
fn columns(cx: &Cx<'_>) -> Vec<Column> {
    let mut columns = vec![Column::right("#", 2)];
    if cx.narrow() {
        // Beside the detail, which says the rest.
        columns.extend([Column::rest(SUGGESTION), Column::left(STATUS, 13)]);
        return columns;
    }
    let (project, test) = match cx.width {
        Width::Compact | Width::Full => (10, 12),
        Width::Wide => (16, 18),
    };
    columns.extend([
        Column::left(PROJECT, project),
        Column::left(TEST, test),
        Column::rest(SUGGESTION),
    ]);
    if cx.width != Width::Compact {
        columns.extend([Column::left(SEEN, 18), Column::left(EVIDENCE, 8)]);
    }
    columns.push(Column::left(STATUS, 13));
    if cx.width == Width::Wide {
        // With room, each number has its bar beside it.
        columns.extend(match cx.list >= SAVES_ROOM {
            true => [Column::left(TIME, 20), Column::left(DISK, 17)],
            false => [Column::right(TIME, 10), Column::right(DISK, 10)],
        });
    }
    columns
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
    let status = s.state().words().unwrap_or_default();
    let find = [&s.change, &s.place, s.evidence.word(), status].map(|w| w.to_lowercase());
    Item {
        key: s.key.clone(),
        group: 0,
        find: find.join(" "),
        vals: vec![
            Val::Text(s.project.clone().unwrap_or_else(|| s.place.clone())),
            num(s.saves.time),
            num(s.saves.bytes.or(s.saves.once)),
            num(cells::rank(s.state())),
        ],
    }
}

impl PageModel for Improve {
    fn tiles(&self, _: &Cx<'_>) -> Vec<Tile> {
        self.tiles.clone()
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        let title = Some("Suggestions".to_owned());
        vec![Section::new(title, true, columns(cx))]
    }

    fn row(&self, cx: &Cx<'_>, at: usize, widths: &[u16]) -> Vec<Line<'static>> {
        let s = &self.rows[at];
        let columns = columns(cx);
        let width = |i: usize| widths.get(i).copied().unwrap_or(0);
        let cells = columns
            .iter()
            .enumerate()
            .map(|(i, column)| match column.name {
                "#" => Line::from(cx.theme.span(Role::Dim, (at + 1).to_string())),
                PROJECT => self.project(cx, s, width(i)),
                TEST => Line::raw(s.test.clone()),
                SUGGESTION => Line::raw(s.change.clone()),
                SEEN => s
                    .seen
                    .clone()
                    .map_or_else(|| Line::from(dash(cx.theme)), Line::raw),
                EVIDENCE => evidence(cx, s.evidence),
                STATUS => cells::status(cx, s.state()),
                TIME => self.time(cx, s, width(i)),
                _ => self.written(cx, s, width(i)),
            });
        cells.collect()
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

    fn mark(&self, _: &Cx<'_>, at: usize) -> Result<Mark, String> {
        let s = &self.rows[at];
        match (&s.followed, s.state().next()) {
            (Some(followed), Some(status)) => Ok(Mark {
                project: followed.project.clone(),
                key: followed.tracked.key.clone(),
                status,
            }),
            _ => Err(
                "This one is worked out from the week's runs each time, so it has no status. It \
                 goes when the runs no longer show it."
                    .into(),
            ),
        }
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        explain::of(cx, at.map(|at| &self.rows[at]), &self.missing)
    }
}
