//! What Analytics and Improve are made of: key numbers, and lists whose rows each have facts, a
//! command that shows more and a place that Enter opens. Each page fills these in, and here they
//! are drawn, found, opened and copied in one way.

pub(crate) mod facts;
mod table;
pub(crate) use table::{Cell, Goes, Head, List, More, Part, Row};

use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::pages::{Copied, Detail, Drawn, Enter, Item, Page, Room, RowKey, Section, Tile};
use crate::say::fitting;
use crate::shell::bars::tiles::short_title;
use crate::theme::Role;
use crate::widgets::details::{Shown, command, heading, lead};
use ratatui::text::Line;

/// A key number and what stands under it, each from its longest form to its shortest.
#[derive(Clone)]
pub(crate) struct Number {
    name: &'static str,
    says: Vec<String>,
    under: Vec<String>,
}

impl Number {
    pub(crate) fn new(name: &'static str, says: &[String], under: &[String]) -> Self {
        Self {
            name,
            says: says.to_vec(),
            under: under.to_vec(),
        }
    }

    /// One that is not there, and in a word why.
    pub(crate) fn missing(name: &'static str, gap: &Gap) -> Self {
        Self::new(name, &[crate::widgets::gap_word(gap).to_owned()], &[])
    }

    /// The first `most` of them side by side.
    pub(crate) fn tiles(cx: &Cx<'_>, numbers: &[Self], most: usize) -> Vec<Tile> {
        let numbers = &numbers[..most.min(numbers.len())];
        let tile = |(number, room): (&Self, usize)| Tile {
            label: number.name.to_owned(),
            value: Line::raw(fitting(&number.says, room)),
            context: Line::from(cx.theme.span(Role::Dim, fitting(&number.under, room))),
        };
        numbers.iter().zip(rooms(cx, numbers)).map(tile).collect()
    }

    /// The cells of its words in their longest forms, each no wider than `most`. `None` when a
    /// line has no form as short as that, or when `name` needs more.
    fn cells(&self, name: &str, most: usize) -> Option<usize> {
        let name = fmt::cells(name) + 1;
        let of = |forms: &Vec<String>| match forms.is_empty() {
            true => Some(0),
            false => forms.iter().map(|f| fmt::cells(f)).find(|f| *f <= most),
        };
        let words = of(&self.says)?.max(of(&self.under)?).max(name);
        (words <= most).then_some(words)
    }
}

/// The cells inside each tile. While the row does not hold them, the widest one that has shorter
/// words takes them, and only then the titles are short. Where that is not enough either, all
/// share the row alike, and what is longer is cut.
fn rooms(cx: &Cx<'_>, numbers: &[Number]) -> Vec<usize> {
    let long = rooms_with(cx, numbers, |number| number.name);
    let short = || rooms_with(cx, numbers, |number| short_title(number.name));
    long.or_else(short).unwrap_or_else(|| {
        let even = cx.tile_room(u16::try_from(numbers.len()).unwrap_or(1));
        vec![even; numbers.len()]
    })
}

/// The cells inside each tile under these titles. `None` when the row does not hold them.
fn rooms_with(
    cx: &Cx<'_>,
    numbers: &[Number],
    title: impl Fn(&Number) -> &'static str,
) -> Option<Vec<usize>> {
    let cells = |number: &Number, most| number.cells(title(number), most);
    let longest = |number: &Number| cells(number, usize::MAX).unwrap_or(0);
    let mut rooms: Vec<usize> = numbers.iter().map(longest).collect();
    loop {
        let wide = |room: &usize| u16::try_from(room + 2).unwrap_or(u16::MAX);
        if cx.tiles_hold(&rooms.iter().map(wide).collect::<Vec<_>>()) {
            return Some(rooms);
        }
        let shorter = numbers.iter().zip(&rooms).enumerate();
        let shorter = shorter.filter_map(|(at, (number, room))| {
            let cells = cells(number, room.checked_sub(1)?)?;
            Some((*room, at, cells))
        });
        let (_, at, cells) = shorter.max()?;
        rooms[at] = cells;
    }
}

/// The lists of a page, one under the other.
#[derive(Default)]
pub(crate) struct Lists {
    lists: Vec<List>,
    /// Each row of the page as its list and its place there.
    places: Vec<(usize, usize)>,
}

impl Lists {
    pub(crate) fn new(lists: Vec<List>) -> Self {
        let of_list = |(at, list): (usize, &List)| {
            let rows = 0..list.rows.len();
            rows.map(move |row| (at, row)).collect::<Vec<_>>()
        };
        let places = lists.iter().enumerate().flat_map(of_list).collect();
        Self { lists, places }
    }

    pub(crate) fn at(&self, at: usize) -> Option<(&List, &Row)> {
        let (list, row) = self.places.get(at)?;
        let list = self.lists.get(*list)?;
        Some((list, list.rows.get(*row)?))
    }

    fn row_at(&self, at: usize) -> Option<&Row> {
        self.at(at).map(|(_, row)| row)
    }

    /// In the order of the lists. A page that sorts adds what it sorts by.
    pub(crate) fn items(&self, cx: &Cx<'_>) -> Vec<Item> {
        let item = |(at, (group, _)): (usize, &(usize, usize))| {
            let row = self.row_at(at)?;
            Some(Item {
                key: RowKey(row.key.clone()),
                group: *group,
                find: row.find(cx),
                vals: Vec::new(),
            })
        };
        self.places.iter().enumerate().filter_map(item).collect()
    }

    pub(crate) fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        let section = |list: &List| {
            let title = Some(list.title.clone());
            Section::new(title, true, list.columns(cx.list))
        };
        self.lists.iter().map(section).collect()
    }

    pub(crate) fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        let row = self.at(at);
        row.map_or_else(Vec::new, |(list, row)| row.draw(cx, list, drawn))
    }

    /// What the row is, its facts, and the command that shows more.
    pub(crate) fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        let Some(row) = self.row_at(at) else {
            return Detail::default();
        };
        let t = cx.theme;
        let mut lines = lead(t, &crate::clean::text(&row.name), room.width);
        lines.push(Line::default());
        lines.extend(facts::lines(t, &row.facts, room.width));
        for part in &row.parts {
            lines.push(Line::default());
            lines.push(heading(t, &part.title, room.width));
            lines.extend(lead(t, &crate::clean::text(&part.name), room.width));
            lines.push(Line::default());
            lines.extend(facts::lines(t, &part.facts, room.width));
        }
        if row.parts.is_empty() {
            lines.push(Line::default());
            let shown = Shown::Command {
                text: &row.more.text,
                note: row.more.note.as_deref(),
            };
            lines.extend(command(t, row.more.name, shown, room.width));
        }
        lines.truncate(usize::from(room.rows));
        Detail::details(Line::default(), lines)
    }

    pub(crate) fn enter(&self, cx: &Cx<'_>, at: Option<usize>) -> Enter {
        let Some(row) = at.and_then(|at| self.row_at(at)) else {
            return Enter::Nothing;
        };
        // Under all projects as one, a row still goes into its own project.
        let go = |page, project: &str, row| Enter::Go {
            page,
            project: Some(project.to_owned()),
            find: String::new(),
            row: Some(row),
        };
        match &row.goes {
            Goes::Run(id) if is_listed(cx, id) => Enter::Run(id.clone()),
            Goes::Target {
                project,
                kind,
                target,
            } if on_speed(cx, (project, kind, target)) => {
                go(Page::Speed, project, RowKey::target(project, kind, target))
            }
            Goes::Finding { project, key } => go(Page::Improve, project, RowKey(key.clone())),
            Goes::LeftOut => Enter::LeftOut,
            // The lists of the other pages hold less than what was read here. The command tells of
            // every kept run.
            _ => Enter::Copy,
        }
    }

    pub(crate) fn copy(&self, at: usize) -> Option<Copied> {
        let more = &self.row_at(at)?.more;
        Some(Copied::Text {
            text: more.text.clone(),
            folder: more.folder.clone(),
            note: more.note.clone(),
        })
    }

    pub(crate) fn run_id(&self, at: usize) -> Option<String> {
        let row = self.row_at(at)?;
        let of_parts = row.parts.iter().flat_map(|part| &part.facts);
        let mut facts = row.facts.iter().chain(of_parts).flatten();
        let id = facts.find(|fact| fact.is == facts::Is::Id);
        id.map(|fact| fact.says.clone())
    }

    pub(crate) fn linked_run(&self, cx: &Cx<'_>, at: usize) -> Option<String> {
        match &self.row_at(at)?.goes {
            Goes::Run(id) => Some(id.clone()).filter(|id| is_listed(cx, id)),
            _ => None,
        }
    }
}

fn is_listed(cx: &Cx<'_>, id: &str) -> bool {
    cx.runs().iter().any(|run| run.id == id)
}

/// Whether Speed has a row for this unit: a run of it in the days that are chosen there.
fn on_speed(cx: &Cx<'_>, (project, kind, target): (&str, &str, &str)) -> bool {
    let window = cx.range().window();
    let targets = cx.commands().map_or(&[][..], |c| &c.targets);
    targets.iter().any(|day| {
        let same = day.project == project && day.kind == kind && day.target == target;
        same && window.holds(day.age) && day.runs + day.reused > 0
    })
}
