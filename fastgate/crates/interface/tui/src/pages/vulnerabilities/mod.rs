//! Leaked keys and known package vulnerabilities, with what to do about each.

mod cells;
mod detail;
mod explain;
mod keys;
mod rows;
mod steps;
#[cfg(test)]
mod tests;
mod tiles;

use crate::cx::{Cx, Gap, Width};
use crate::pages::projects;
use crate::pages::{
    Column, Copied, Detail, Drawn, Enter, Fixed, PageModel, Room, Section, Sort, Tile,
};
use crate::theme::Role;
use crate::widgets::wrapped;
use fastgate_status::Vulnerabilities;
use ratatui::text::Line;
use rows::Row;

struct Shown {
    keys: keys::Keys,
    rows: Vec<Row>,
    tiles: Vec<Tile>,
    /// The rows are one project's steps and findings.
    one: bool,
    empty: Vec<Line<'static>>,
}

const PROJECT: &str = "Project";
const WORST: &str = "Worst";
const FIRST: &str = "Do first";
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
    let mut rows = Vec::new();
    let keys = keys::Keys::rows(cx, &mut rows);
    if let Ok(all) = &all {
        rows.extend(rows::of(cx, all));
    }
    let one = cx.scope.project().is_some();
    let sorts = if one { FINDINGS } else { PROJECTS };
    let fixed = Fixed {
        items: rows
            .iter()
            .enumerate()
            .map(|(at, row)| rows::item(at, row, sorts))
            .collect(),
        sorts,
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    let page = Shown {
        keys,
        tiles: tiles::of(cx, &all),
        empty: empty(cx, &all),
        one,
        rows,
    };
    (fixed, Box::new(page))
}

/// How many open findings of high severity or worse the menu shows beside the page.
pub(crate) fn needs_a_look(cx: &Cx<'_>) -> Result<usize, Gap> {
    let every = cx.vulnerabilities()?.projects.iter();
    Ok(every
        .flat_map(|p| p.open())
        .filter(|f| rows::high(f))
        .count())
}

/// What stands in place of the table.
fn empty(cx: &Cx<'_>, all: &Result<&Vulnerabilities, Gap>) -> Vec<Line<'static>> {
    let (role, text) = match all {
        Err(Gap::Reading) => (Role::Dim, "Reading…".to_owned()),
        Err(Gap::Nothing(why)) => (Role::Text, detail::sentence(why)),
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
    let Some(id) = cx.scope.project() else {
        if let Some(said) = projects::all_temporary(cx) {
            return said;
        }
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
    /// The projects that the list does not have: those nobody checked, and the temporary ones.
    fn not_listed(&self, cx: &Cx<'_>) -> Option<String> {
        let listed = self.rows.len() - self.keys.count;
        let unchecked = projects::shown(cx).count().saturating_sub(listed);
        let unchecked = (unchecked > 0).then(|| format!("{unchecked} not checked yet"));
        let said: Vec<String> = unchecked
            .into_iter()
            .chain(projects::left_out(cx))
            .collect();
        (!said.is_empty()).then(|| said.join(", "))
    }
}

fn of_projects(cx: &Cx<'_>, rows: &[Row]) -> Vec<Column> {
    if cx.narrow() {
        return vec![
            Column::rest(PROJECT),
            Column::left(WORST, 8),
            Column::right(OPEN, 5),
            Column::right(UNKNOWN, 7),
        ];
    }
    let names = rows.iter().filter_map(|row| match row {
        Row::Project(p) => Some(p.name.clone()),
        _ => None,
    });
    let mut columns = vec![
        Column::left(PROJECT, projects::name_cells(cx, names)),
        Column::left(WORST, 8),
        Column::right(OPEN, 5),
        Column::right(UNKNOWN, 7),
        Column::rest(FIRST),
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
        let keys = self.keys.section(cx);
        if self.one {
            let mut steps = steps::section(cx);
            let mut found = Section::new(Some("Findings".into()), true, findings(cx));
            let first = match self.rows.first() {
                Some(Row::Step(_)) => &mut steps,
                _ => &mut found,
            };
            self.keys.quiet(cx, first);
            return vec![keys, steps, found];
        }
        let columns = of_projects(cx, &self.rows);
        let mut projects = Section {
            note: Some(projects::counted(cx, self.rows.len() - self.keys.count)),
            left_out: self.not_listed(cx),
            ..Section::new(Some("Projects".into()), true, columns)
        };
        self.keys.quiet(cx, &mut projects);
        vec![keys, projects]
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        drawn.row(|name, width| match &self.rows[at] {
            Row::Key(key) => key.cell(cx, name, width),
            Row::Project(p) => cells::project(cx, p, name),
            Row::Step(step) => steps::cell(cx, step, name, width),
            Row::Finding(f) => cells::finding(cx, f, name, width),
            Row::Unknown(u) => cells::unknown(cx, u, name, width),
        })
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        let note = cx.theme.span(Role::Dim, self.keys.note.clone());
        let mut lines = vec![Line::from(note)];
        lines.extend(self.empty.clone());
        lines
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        match &self.rows[at] {
            Row::Key(key) => key.detail(cx, room),
            Row::Project(p) => detail::project(cx, p, room),
            Row::Step(step) => steps::detail(cx, step, room),
            Row::Finding(f) => detail::finding(cx, f, room),
            Row::Unknown(u) => detail::unknown(cx, u, room),
        }
    }

    /// A project's own findings.
    fn enter(&self, _: &Cx<'_>, at: Option<usize>) -> Enter {
        match at.map(|at| &self.rows[at]) {
            Some(Row::Key(key)) if !self.one => {
                key.project.clone().map_or(Enter::Nothing, Enter::Project)
            }
            Some(Row::Project(project)) => Enter::Project(project.id.clone()),
            _ => Enter::Nothing,
        }
    }

    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied {
        match &self.rows[at] {
            Row::Key(_) => Copied::Nothing("There is no command to copy for this check.".into()),
            Row::Project(p) => Copied::Text {
                text: detail::LISTS.into(),
                folder: Some(p.root.clone().into()),
                note: None,
            },
            Row::Step(step) => steps::copy(cx, step),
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
