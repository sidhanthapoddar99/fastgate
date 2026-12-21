//! Vulnerabilities: which packages of each project have a known one, what fixes it, and what
//! nobody could check.

mod cells;
mod detail;
mod explain;
mod rows;
#[cfg(test)]
mod tests;
mod tiles;

use crate::cx::{Cx, Gap, Width};
use crate::pages::{
    Column, Copied, Detail, Enter, Fixed, Item, Page, PageModel, Room, RowKey, Section, Sort, Tile,
    Val,
};
use crate::theme::Role;
use crate::widgets::wrapped;
use fastgate_status::Vulnerabilities;
use ratatui::text::Line;
use rows::{Project, Row};

struct Shown {
    rows: Vec<Row>,
    tiles: Vec<Tile>,
    /// The rows are one project's findings, not the projects.
    one: bool,
    empty: Vec<Line<'static>>,
}

const PROJECT: &str = "Project";
const WORST: &str = "Worst";
const OPEN: &str = "Open";
const UNKNOWN: &str = "Unknown";
const GATE: &str = "Gate";
const CHECKED: &str = "Checked";
const SEVERITY: &str = "Severity";
const PACKAGE: &str = "Package";
const VERSION: &str = "Version";
const FIXED: &str = "Fixed in";
const ADVISORY: &str = "Advisory";
const LOCKFILE: &str = "Lockfile";

const PROJECTS: &[Sort] = &[Sort::up(PROJECT), Sort::down(OPEN), Sort::down(CHECKED)];
const FINDINGS: &[Sort] = &[Sort::up(PACKAGE), Sort::down(SEVERITY), Sort::up(LOCKFILE)];

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let all = cx.vulnerabilities();
    let rows = all
        .as_ref()
        .map_or_else(|_| Vec::new(), |all| rows::of(cx, all));
    let one = cx.scope.project.is_some();
    let fixed = Fixed {
        items: rows
            .iter()
            .enumerate()
            .map(|(at, row)| item(at, row))
            .collect(),
        sorts: if one { FINDINGS } else { PROJECTS },
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    let page = Shown {
        tiles: tiles::of(cx, &all),
        empty: empty(cx, &all),
        one,
        rows,
    };
    (fixed, Box::new(page))
}

/// How many open findings of high severity or worse the menu shows beside the page.
pub(crate) fn needs_a_look(cx: &Cx<'_>) -> Result<usize, Gap> {
    let shown = cx.vulnerabilities()?.projects.iter();
    let shown = shown.filter(|p| cx.shows(&p.project));
    Ok(shown
        .flat_map(|p| p.open())
        .filter(|f| rows::high(f))
        .count())
}

fn item(at: usize, row: &Row) -> Item {
    let num = |n: usize| Val::Num(n as u64);
    let (key, find, vals) = match row {
        Row::Project(p) => (
            format!("project:{}", p.id),
            format!("{} {}", p.name, p.open.words()),
            vec![
                Val::Text(p.name.clone()),
                num(p.open.all()),
                Val::Num(u64::try_from(p.checked_ms).unwrap_or(0)),
            ],
        ),
        Row::Finding(f) => (
            // One lockfile can hold a package twice, in two versions.
            format!(
                "finding:{}\u{1f}{}\u{1f}{}\u{1f}{}",
                f.lockfile,
                f.package,
                f.version,
                f.ids.first().map_or("", String::as_str)
            ),
            [
                &f.package,
                &f.version,
                rows::word(f),
                &f.title,
                &f.lockfile,
                &f.ids.join(" "),
            ]
            .join(" "),
            vec![
                Val::Text(f.package.clone()),
                f.severity.map_or(Val::Missing, |s| Val::Num(s as u64)),
                Val::Text(f.lockfile.clone()),
            ],
        ),
        Row::Unknown(u) => (
            format!("unknown:{at}"),
            format!(
                "unknown {} {}",
                u.path.as_deref().unwrap_or_default(),
                u.why
            ),
            vec![
                Val::Missing,
                Val::Missing,
                u.path.clone().map_or(Val::Missing, Val::Text),
            ],
        ),
    };
    Item {
        key: RowKey(key),
        group: 0,
        find: find.to_lowercase(),
        vals,
    }
}

/// What stands in place of the table.
fn empty(cx: &Cx<'_>, all: &Result<&Vulnerabilities, Gap>) -> Vec<Line<'static>> {
    let (role, text) = match all {
        Err(Gap::Reading) => (Role::Dim, "Reading…".to_owned()),
        Err(Gap::Nothing(why)) => (Role::Text, format!("{}.", crate::say::first_up(why))),
        Err(Gap::Unknown(why)) => (
            Role::Text,
            format!("Unknown, because the lists here could not be read: {why}."),
        ),
        Ok(all) => (Role::Text, nothing(cx, all)),
    };
    wrapped(cx.theme, role, &text, cx.wide.clamp(20, 76))
}

/// Nothing is listed: the project was not checked, or was and has nothing.
fn nothing(cx: &Cx<'_>, all: &Vulnerabilities) -> String {
    let Some(id) = cx.scope.project.as_deref() else {
        return "No project with a lockfile was checked yet. fastgate run checks its own.".into();
    };
    let name = cx.facts.names.project(id);
    let Some(one) = rows::one(cx, all) else {
        return format!(
            "{name} was not checked yet, or it has no lockfile. fastgate vulnerabilities says \
             which."
        );
    };
    let read = crate::fmt::count(one.lockfiles, "lockfile", "lockfiles");
    let packages = crate::fmt::count(one.packages, "package", "packages");
    let mut text = format!("No known vulnerability in the {packages} of {read}.");
    if !one.not_checked.is_empty() {
        text.push_str(&format!(" Not checked: {}.", one.not_checked.join(", ")));
    }
    if !one.excluded.is_empty() {
        text.push_str(&format!(" Left out: {}.", one.excluded.join(", ")));
    }
    text
}

impl Shown {
    fn columns(&self, cx: &Cx<'_>) -> Vec<Column> {
        match self.one {
            true => findings(cx),
            false => projects(cx),
        }
    }
}

fn projects(cx: &Cx<'_>) -> Vec<Column> {
    if cx.narrow() {
        return vec![
            Column::rest(PROJECT),
            Column::left(WORST, 8),
            Column::right(OPEN, 5),
            Column::right(UNKNOWN, 7),
        ];
    }
    let mut columns = vec![
        Column::left(PROJECT, if cx.width == Width::Wide { 24 } else { 16 }),
        Column::left(WORST, 8),
        Column::right(OPEN, 5),
        Column::right(UNKNOWN, 7),
        Column::rest(PACKAGE),
        Column::left(GATE, 8),
    ];
    if cx.width != Width::Compact {
        columns.push(Column::left(CHECKED, 14));
    }
    columns
}

fn findings(cx: &Cx<'_>) -> Vec<Column> {
    let mut columns = vec![Column::left(SEVERITY, 8), Column::rest(PACKAGE)];
    if cx.narrow() {
        columns.push(Column::left(FIXED, 10));
        return columns;
    }
    columns.extend([Column::left(VERSION, 12), Column::left(FIXED, 12)]);
    // The detail names it beside a list without the room.
    if cx.width != Width::Compact {
        columns.push(Column::left(ADVISORY, 20));
    }
    if cx.width == Width::Wide {
        columns.push(Column::left(LOCKFILE, 32));
    }
    columns
}

impl PageModel for Shown {
    fn tiles(&self, _: &Cx<'_>) -> Vec<Tile> {
        self.tiles.clone()
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        let title = if self.one { "Findings" } else { "Projects" };
        vec![Section::new(Some(title.into()), true, self.columns(cx))]
    }

    fn row(&self, cx: &Cx<'_>, at: usize, widths: &[u16]) -> Vec<Line<'static>> {
        let columns = self.columns(cx);
        let cells = columns.iter().enumerate().map(|(i, column)| {
            let width = widths.get(i).copied().unwrap_or(0);
            match &self.rows[at] {
                Row::Project(p) => cells::project(cx, p, column.name),
                Row::Finding(f) => cells::finding(cx, f, column.name, width),
                Row::Unknown(u) => cells::unknown(cx, u, column.name, width),
            }
        });
        cells.collect()
    }

    fn empty(&self, _: &Cx<'_>) -> Vec<Line<'static>> {
        self.empty.clone()
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        match &self.rows[at] {
            Row::Project(p) => detail::project(cx, p, room),
            Row::Finding(f) => detail::finding(cx, f, room),
            Row::Unknown(u) => detail::unknown(cx, u, room),
        }
    }

    /// A project's own findings.
    fn enter(&self, _: &Cx<'_>, at: Option<usize>) -> Enter {
        match at.map(|at| &self.rows[at]) {
            Some(Row::Project(Project { id, .. })) => Enter::Go {
                page: Page::Vulnerabilities,
                project: Some(id.clone()),
                find: String::new(),
                row: None,
            },
            _ => Enter::Nothing,
        }
    }

    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied {
        match &self.rows[at] {
            Row::Project(p) => Copied::Text {
                text: detail::LISTS.into(),
                folder: Some(p.root.clone().into()),
                note: None,
            },
            Row::Finding(f) => match detail::link(f) {
                Some(text) => Copied::Text {
                    text,
                    folder: None,
                    note: None,
                },
                None => Copied::Nothing("This finding names no advisory.".into()),
            },
            Row::Unknown(_) => Copied::Text {
                text: detail::LISTS.into(),
                folder: cx
                    .vulnerabilities()
                    .ok()
                    .and_then(|all| rows::one(cx, all))
                    .map(|one| one.root.clone().into()),
                note: None,
            },
        }
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        explain::of(cx, at.map(|at| &self.rows[at]))
    }
}
