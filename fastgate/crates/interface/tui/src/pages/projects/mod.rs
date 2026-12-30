//! The first level of a page about projects: one row for each project with what the page is about,
//! those that need a look first. Enter opens the project, which then has the whole page.

mod detail;
mod errors;
mod folders;
mod improve;
mod runs;
mod speed;
mod usage;
mod week;

use crate::cx::Cx;
use crate::fmt;
use crate::pages::{
    Column, Copied, Detail, Drawn, Enter, Fixed, Item, Page, PageModel, Room, RowKey, Section,
    Sort, Tile, Val,
};
use crate::say;
use crate::theme::Role;
use crate::widgets::wrapped;
use ratatui::text::Line;

/// Whose numbers a row has.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Who {
    Project(String),
    /// Every project as one.
    All,
    /// What belongs to no project that is known.
    Nobody,
}

impl Who {
    fn name(&self, cx: &Cx<'_>) -> String {
        match self {
            Self::Project(id) => cx.facts.names.project(id),
            Self::All => ALL.to_owned(),
            Self::Nobody => "no project known".to_owned(),
        }
    }

    fn cell(&self, cx: &Cx<'_>) -> Line<'static> {
        match self {
            Self::Project(id) => say::project(cx, id),
            _ => crate::widgets::dotted(None, self.name(cx)),
        }
    }
}

/// How the pages call every project as one.
pub(crate) const ALL: &str = "All projects";

/// A row: whose it is, the box it stands in, and what the rows are sorted by.
struct Row<T> {
    who: Who,
    group: usize,
    vals: Vec<Val>,
    of: T,
}

/// What one page says of its projects.
trait Table {
    const TILED: bool = true;

    /// What the page works out once for each project.
    type Of;
    /// What its key numbers are made of.
    type Sums;

    fn sorts() -> &'static [Sort];
    fn words() -> &'static [(&'static str, &'static str)];
    fn about() -> &'static str;
    /// The projects in the page's own order, box after box, and the sums over them.
    fn read(cx: &Cx<'_>) -> (Vec<Row<Self::Of>>, Self::Sums);
    fn tiles(cx: &Cx<'_>, sums: &Self::Sums) -> Vec<Tile>;
    /// The title of each box, and its columns after the project's name in so many cells.
    fn sections(
        cx: &Cx<'_>,
        rows: &[Row<Self::Of>],
        cells: u16,
    ) -> Vec<(&'static str, Vec<Column>)>;
    fn cell(cx: &Cx<'_>, of: &Self::Of, column: &str, cells: u16) -> Line<'static>;
    /// What the details say of the project first on this page, with its heading.
    fn part(_: &Cx<'_>, _: &Self::Of, _: u16) -> Option<detail::Part> {
        None
    }
    /// What `?` says of the page beside its words.
    fn explain(_: &Cx<'_>, _: &Self::Sums) -> Vec<(String, String)> {
        Vec::new()
    }
}

struct Projects<T: Table> {
    rows: Vec<Row<T::Of>>,
    sums: T::Sums,
}

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    match cx.on {
        Page::Errors => made::<errors::Errors>(cx),
        Page::Speed => made::<speed::Speed>(cx),
        Page::Improve => made::<improve::Improve>(cx),
        Page::Activity => made::<usage::Activity>(cx),
        Page::Analytics => made::<usage::Analytics>(cx),
        Page::CodeQuality => made::<folders::Folders>(cx),
        _ => made::<runs::Runs>(cx),
    }
}

fn made<T: Table + 'static>(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let (rows, sums) = T::read(cx);
    let items = rows.iter().map(|row| item(cx, row)).collect();
    let fixed = Fixed {
        items,
        sorts: T::sorts(),
        words: T::words(),
        about: T::about(),
    };
    (fixed, Box::new(Projects::<T> { rows, sums }))
}

/// The projects a list shows: every one the document names, without the hidden ones.
pub(in crate::pages) fn shown<'a>(cx: &Cx<'a>) -> impl Iterator<Item = &'a String> {
    let aside = &cx.facts.aside;
    let all = cx.facts.names.projects().iter();
    all.filter(|id| !aside.hides(id))
}

/// Git reads the current worktree for its own project. The list and its copy must name that one.
pub(super) fn folder<'a>(cx: &Cx<'a>, id: &str) -> Option<&'a std::path::Path> {
    if cx.on == Page::CodeQuality && cx.facts.here.as_deref() == Some(id) {
        Some(&cx.doc.folder)
    } else {
        cx.facts.names.folder(id).map(std::path::Path::new)
    }
}

fn item<T>(cx: &Cx<'_>, row: &Row<T>) -> Item {
    let name = row.who.name(cx);
    let (key, find) = match &row.who {
        Who::Project(id) => {
            let folder = folder(cx, id).and_then(|p| p.to_str()).unwrap_or_default();
            (RowKey::opens(id), format!("{name} {id} {folder}"))
        }
        Who::All => (RowKey::opens_all(), name),
        Who::Nobody => (RowKey("no-project".into()), name),
    };
    Item {
        key,
        group: row.group,
        find: find.to_lowercase(),
        vals: row.vals.clone(),
    }
}

/// What a list of projects leaves out, or shows only for now.
pub(in crate::pages) fn left_out(cx: &Cx<'_>) -> Option<String> {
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

/// The column of the names.
const PROJECT: &str = "Project";
const LEAST_NAME: u16 = 9;

/// The cells of a column of projects: as wide as the longest name, so none is cut while the other
/// columns have room.
pub(in crate::pages) fn name_cells(cx: &Cx<'_>, names: impl Iterator<Item = String>) -> u16 {
    let longest = names.map(|name| fmt::cells(&name)).max().unwrap_or(0);
    // The name stands after its dot.
    let longest = u16::try_from(longest + 2).unwrap_or(u16::MAX);
    longest.clamp(LEAST_NAME, (cx.list * 2 / 5).max(LEAST_NAME))
}

/// The columns that have room in `cells`, with `rest` cells kept for the one that takes the rest.
/// Each has a rank, and where not all fit those with the highest go first.
fn ranked(columns: &[(u8, Column)], rest: u16, cells: u16) -> Vec<Column> {
    let mut most = columns.iter().map(|(rank, _)| *rank).max().unwrap_or(0);
    loop {
        let kept = columns.iter().filter(|(rank, _)| *rank <= most);
        let kept: Vec<Column> = kept.map(|(_, column)| column.clone()).collect();
        if most == 0 || crate::shell::layout::needs(&kept) + rest <= cells {
            return kept;
        }
        most -= 1;
    }
}

/// What an empty list of projects says when every known project is a hidden temporary one.
pub(in crate::pages) fn all_temporary(cx: &Cx<'_>) -> Option<String> {
    let hidden = cx.facts.aside.hidden().len();
    (hidden > 0).then(|| {
        format!(
            "Every project here is in a temporary folder. P shows {}.",
            fmt::count(hidden as u64, "project", "projects")
        )
    })
}

/// How many projects a box holds, for its edge.
pub(in crate::pages) fn counted(cx: &Cx<'_>, count: usize) -> Line<'static> {
    let count = fmt::count(count as u64, "project", "projects");
    Line::from(cx.theme.span(Role::Dim, count))
}

impl<T: Table> PageModel for Projects<T> {
    fn tiled(&self) -> bool {
        T::TILED
    }

    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        T::tiles(cx, &self.sums)
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        let name = name_cells(cx, self.rows.iter().map(|row| row.who.name(cx)));
        let rest = cx
            .list
            .saturating_sub(name + crate::shell::layout::gap(cx.list));
        let mut left = left_out(cx);
        let last = self.rows.last().map_or(0, |row| row.group);
        let sections = T::sections(cx, &self.rows, rest).into_iter().enumerate();
        sections
            .map(|(group, (title, mut columns))| {
                columns.insert(0, Column::left(PROJECT, name));
                let here = self.rows.iter().filter(|row| row.group == group);
                let count = here.filter(|row| matches!(row.who, Who::Project(_)));
                Section {
                    note: Some(counted(cx, count.count())),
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
            PROJECT => row.who.cell(cx),
            _ => T::cell(cx, &row.of, name, cells),
        })
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        let said = |text: &str| wrapped(cx.theme, Role::Text, text, 76);
        match (cx.commands(), all_temporary(cx)) {
            (Err(gap), _) => say::unread(cx, &gap),
            (Ok(_), Some(text)) => said(&text),
            (Ok(_), None) if cx.on == Page::CodeQuality => {
                said("No project folder is known. Run fastgate analyze code in a checkout.")
            }
            (Ok(_), None) => said("No run is kept yet. `fastgate run` in a project starts one."),
        }
    }

    fn tells_all(&self) -> bool {
        true
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        let row = &self.rows[at];
        let part = T::part(cx, &row.of, room.width);
        detail::detail(cx, &row.who, part, room)
    }

    fn enter(&self, _: &Cx<'_>, at: Option<usize>) -> Enter {
        let row = at.and_then(|at| self.rows.get(at));
        match row.map(|row| &row.who) {
            Some(Who::Project(id)) => Enter::Project(id.clone()),
            Some(Who::All) => Enter::AllProjects,
            Some(Who::Nobody) | None => Enter::Nothing,
        }
    }

    /// The project's folder.
    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied {
        let folder = match &self.rows[at].who {
            Who::Project(id) => folder(cx, id).and_then(|p| p.to_str()),
            Who::All | Who::Nobody => {
                return Copied::Nothing("This row is of no single project.".into());
            }
        };
        folder.map_or_else(
            || Copied::Nothing("The folder of this project is not known.".into()),
            |folder| Copied::whole(folder.to_owned()),
        )
    }

    fn explain(&self, cx: &Cx<'_>, _: Option<usize>) -> Vec<(String, String)> {
        let ahead = cx.commands().map_or(0, |c| c.ahead);
        let ahead = (ahead > 0).then(|| ("Not counted".to_owned(), super::runs::ahead(ahead)));
        let mut said = T::explain(cx, &self.sums);
        said.extend(ahead);
        said
    }
}
