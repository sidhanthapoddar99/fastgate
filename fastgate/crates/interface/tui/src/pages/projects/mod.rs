//! The first level of a page about projects: one row for each project with what the page is about,
//! those that need a look first. Enter opens the project, which then has the whole page.

mod detail;
mod runs;
mod week;

use crate::cx::Cx;
use crate::fmt;
use crate::pages::{
    Column, Copied, Detail, Drawn, Enter, Fixed, Item, PageModel, Room, RowKey, Section, Sort,
    Tile, Val,
};
use crate::say;
use crate::theme::Role;
use crate::widgets::wrapped;
use ratatui::text::Line;

/// A row: the project, the box it stands in, and what the rows are sorted by.
struct Row<T> {
    id: String,
    group: usize,
    vals: Vec<Val>,
    of: T,
}

/// What one page says of its projects.
trait Table {
    /// What the page works out once for each project.
    type Of;

    fn sorts() -> &'static [Sort];
    fn words() -> &'static [(&'static str, &'static str)];
    fn about() -> &'static str;
    /// The projects in the page's own order, box after box.
    fn rows(cx: &Cx<'_>) -> Vec<Row<Self::Of>>;
    fn tiles(cx: &Cx<'_>) -> Vec<Tile>;
    /// The title of each box, and its columns after the project's name in so many cells.
    fn sections(
        cx: &Cx<'_>,
        rows: &[Row<Self::Of>],
        cells: u16,
    ) -> Vec<(&'static str, Vec<Column>)>;
    fn cell(cx: &Cx<'_>, of: &Self::Of, column: &str, cells: u16) -> Line<'static>;
}

struct Projects<T: Table> {
    rows: Vec<Row<T::Of>>,
}

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    made::<runs::Runs>(cx)
}

fn made<T: Table + 'static>(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let rows = T::rows(cx);
    let items = rows.iter().map(|row| item(cx, row)).collect();
    let fixed = Fixed {
        items,
        sorts: T::sorts(),
        words: T::words(),
        about: T::about(),
    };
    (fixed, Box::new(Projects::<T> { rows }))
}

/// The projects a list shows: every one the document names, without the hidden ones.
fn shown<'a>(cx: &Cx<'a>) -> impl Iterator<Item = &'a String> {
    let aside = &cx.facts.aside;
    let all = cx.facts.names.projects().iter();
    all.filter(|id| !aside.hides(id))
}

fn item<T>(cx: &Cx<'_>, row: &Row<T>) -> Item {
    let names = &cx.facts.names;
    let folder = names.folder(&row.id).unwrap_or_default();
    Item {
        key: RowKey::opens(&row.id),
        group: row.group,
        find: format!("{} {} {folder}", names.project(&row.id), row.id).to_lowercase(),
        vals: row.vals.clone(),
    }
}

/// What the list leaves out, or shows only for now.
fn left_out(cx: &Cx<'_>) -> Option<String> {
    let hidden = cx.facts.aside.hidden().len() as u64;
    let ones = |n: u64| {
        format!(
            "{} temporary {}",
            fmt::number(n),
            if n == 1 { "one" } else { "ones" }
        )
    };
    match cx.temporary_known() {
        Err(_) => Some("which ones are temporary is unknown".into()),
        Ok(_) if hidden > 0 => Some(format!("P shows {}", ones(hidden))),
        Ok(all) if all > 0 && cx.scope.temporary => Some(format!("P hides {}", ones(all as u64))),
        Ok(_) => None,
    }
}

/// The column of the names: as wide as the longest, so none is cut while the others have room.
const PROJECT: &str = "Project";
const LEAST_NAME: u16 = 9;

impl<T: Table> Projects<T> {
    fn names(&self, cx: &Cx<'_>) -> u16 {
        let cells = |row: &Row<T::Of>| fmt::cells(&cx.facts.names.project(&row.id));
        let longest = self.rows.iter().map(cells).max().unwrap_or(0);
        // The name stands after its dot.
        let longest = u16::try_from(longest + 2).unwrap_or(u16::MAX);
        longest.clamp(LEAST_NAME, (cx.list * 2 / 5).max(LEAST_NAME))
    }
}

impl<T: Table> PageModel for Projects<T> {
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        T::tiles(cx)
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        let name = self.names(cx);
        let rest = cx
            .list
            .saturating_sub(name + crate::shell::layout::gap(cx.list));
        let mut left = left_out(cx);
        let last = self.rows.last().map_or(0, |row| row.group);
        let sections = T::sections(cx, &self.rows, rest).into_iter().enumerate();
        sections
            .map(|(group, (title, mut columns))| {
                columns.insert(0, Column::left(PROJECT, name));
                let count = self.rows.iter().filter(|row| row.group == group).count();
                let count = fmt::count(count as u64, "project", "projects");
                Section {
                    note: Some(Line::from(cx.theme.span(Role::Dim, count))),
                    // Under the last row there is, so it is said once and always.
                    left_out: left.take_if(|_| group == last),
                    ..Section::new(Some(title.into()), true, columns)
                }
            })
            .collect()
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        let row = &self.rows[at];
        drawn.row(|name, cells| match name {
            PROJECT => say::project(cx, &row.id),
            _ => T::cell(cx, &row.of, name, cells),
        })
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        let said = |text: &str| wrapped(cx.theme, Role::Text, text, 76);
        match (cx.commands(), cx.facts.aside.hidden().len()) {
            (Err(gap), _) => say::unread(cx, &gap),
            (Ok(_), 0) => said("No run is kept yet. `fastgate run` in a project starts one."),
            (Ok(_), n) => said(&format!(
                "Every project here is in a temporary folder. P shows {}.",
                fmt::count(n as u64, "project", "projects")
            )),
        }
    }

    fn tells_all(&self) -> bool {
        true
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        detail::detail(cx, &self.rows[at].id, room)
    }

    fn enter(&self, _: &Cx<'_>, at: Option<usize>) -> Enter {
        let row = at.and_then(|at| self.rows.get(at));
        row.map_or(Enter::Nothing, |row| Enter::Project(row.id.clone()))
    }

    /// The project's folder.
    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied {
        let folder = cx.facts.names.folder(&self.rows[at].id);
        folder.map_or_else(
            || Copied::Nothing("The folder of this project is not known.".into()),
            |folder| Copied::whole(folder.to_owned()),
        )
    }

    fn explain(&self, cx: &Cx<'_>, _: Option<usize>) -> Vec<(String, String)> {
        let ahead = cx.commands().map_or(0, |c| c.ahead);
        let said = (ahead > 0).then(|| ("Not counted".to_owned(), super::runs::ahead(ahead)));
        said.into_iter().collect()
    }
}
