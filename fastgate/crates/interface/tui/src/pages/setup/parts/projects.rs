//! The projects that fastgate keeps something of, each with a mark that chooses it, and under them
//! the two rows that choose the temporary ones and remove the chosen ones.

use crate::cx::{Cx, Width};
use crate::pages::setup::{Place, Setup};
use crate::pages::{CHOSEN, Column, Detail, Drawn, Room, Section};
use crate::projects::{List, Project, bytes, count, size};
use crate::theme::Role;
use crate::widgets::{commands, told_in};
use crate::{fmt, say};
use ratatui::text::Line;

pub(super) const TITLE: &str = "Projects · Space or a click on [ ] chooses one";
pub(super) const CLEAN: &str = "Clean up projects · nothing goes before you say yes";
const CHOOSE: &str = "Choose the temporary ones";
const REMOVE: &str = "Remove the chosen ones";
/// The projects in view at once.
const ROWS: usize = 10;

const NAME: &str = "Project";
const RUNS: &str = "Runs";
const LAST: &str = "Last run";
const SIZE: &str = "Size";
const MARK: &str = "Mark";
const FOLDER: &str = "Folder, or why it stays";

/// The rows of the list, or the one that says why there is none.
pub(super) fn places(cx: &Cx<'_>) -> Vec<Place> {
    match cx.projects.all().len() {
        0 => vec![Place::NoProjects],
        n => (0..n)
            .map(Place::Project)
            .chain([Place::ProjectSum])
            .collect(),
    }
}

pub(super) fn clean(cx: &Cx<'_>) -> Vec<Place> {
    match cx.projects.all() {
        [] => Vec::new(),
        _ => vec![Place::ChooseTemporary, Place::RemoveProjects],
    }
}

/// How each project is called: by its name, or by its whole ID where two have one name.
pub(in crate::pages::setup) fn names(cx: &Cx<'_>) -> Vec<String> {
    let all = cx.projects.all().iter();
    let names: Vec<String> = all
        .map(|one| cx.facts.names.project(&one.project))
        .collect();
    let mut seen = std::collections::BTreeMap::new();
    for name in &names {
        *seen.entry(name.clone()).or_insert(0) += 1;
    }
    let named = names.into_iter().zip(cx.projects.all());
    let whole = named.map(|(name, one)| match seen.get(&name) {
        Some(1) => name,
        _ => one.project.clone(),
    });
    whole.collect()
}

pub(in crate::pages::setup) fn section(setup: &Setup, cx: &Cx<'_>, title: String) -> Section {
    if cx.projects.all().is_empty() {
        return Section::new(Some(title), false, vec![Column::rest("")]);
    }
    let marks = cx.projects.all().iter().map(|one| mark(cx, one).0);
    let marks = widest(marks.chain([chosen(cx)])).clamp(6, 16);
    let small = cx.width == Width::Compact;
    let last = if small { 8 } else { 9 };
    let mut columns = vec![Column::left(CHOSEN, 3)];
    columns[0].head = String::new();
    let numbers = [
        Column::right(RUNS, 6),
        Column::left(LAST, last),
        Column::right(SIZE, 8),
        Column::left(MARK, marks),
    ];
    if small {
        columns.push(Column::rest(NAME));
        columns.extend(numbers);
    } else {
        // The name and the folder share what the numbers leave.
        let fixed = 3 + 6 + last + 8 + marks + 6 * 2;
        let half = cx.list.saturating_sub(fixed) / 2;
        let name = widest(setup.projects.iter().cloned());
        columns.push(Column::left(NAME, name.clamp(12, half.clamp(12, 40))));
        columns.extend(numbers);
        columns.push(Column::rest(FOLDER));
    }
    Section::new(Some(title), true, columns).at_most(ROWS)
}

fn widest(all: impl Iterator<Item = String>) -> u16 {
    let most = all.map(|text| fmt::cells(&text)).max().unwrap_or(0);
    u16::try_from(most).unwrap_or(u16::MAX)
}

/// What holds of a project, in a word or two, and its colour.
fn mark(cx: &Cx<'_>, one: &Project) -> (String, Role) {
    if one.active.is_some() {
        return ("active".into(), Role::Ok);
    }
    if cx.projects.stayed.contains_key(&one.project) {
        return ("not removed".into(), Role::Warn);
    }
    if one.half_removed {
        return ("half removed".into(), Role::Warn);
    }
    let marks = [(one.temporary, "temporary"), (one.gone, "gone")];
    let marks: Vec<&str> = marks.iter().filter(|m| m.0).map(|m| m.1).collect();
    (marks.join(", "), Role::Dim)
}

/// Why it stays, where there is a reason.
fn stays<'a>(cx: &Cx<'a>, one: &'a Project) -> Option<&'a String> {
    let stayed = || cx.projects.stayed.get(&one.project);
    one.active.as_ref().or_else(stayed)
}

/// Its size, `…` while it is being measured.
fn takes(cx: &Cx<'_>, bytes: Option<u64>) -> String {
    match bytes {
        None if cx.projects.reading => "…".into(),
        bytes => size(bytes),
    }
}

/// `3 chosen`, or nothing.
fn chosen(cx: &Cx<'_>) -> String {
    match cx.projects.chosen.len() {
        0 => String::new(),
        n => format!("{} chosen", fmt::number(n as u64)),
    }
}

pub(in crate::pages::setup) fn cells(
    setup: &Setup,
    cx: &Cx<'_>,
    place: Place,
    drawn: Drawn<'_>,
) -> Vec<Line<'static>> {
    let t = cx.theme;
    match place {
        Place::Project(at) => {
            let one = &cx.projects.all()[at];
            drawn.row(|column, width| project(cx, one, &setup.projects[at], (column, width)))
        }
        Place::ProjectSum => {
            let all = cx.projects.all();
            let line = |text| Line::styled(text, t.bold());
            drawn.row(|column, _| match column {
                NAME => line(count(all.len())),
                RUNS => line(fmt::number(all.iter().map(|one| one.runs).sum())),
                SIZE => line(takes(cx, bytes(all.iter().map(|one| one.bytes)))),
                MARK => Line::from(t.span(Role::Accent, chosen(cx))),
                _ => Line::default(),
            })
        }
        Place::ChooseTemporary | Place::RemoveProjects => {
            let (name, _, says) = action(cx, place);
            vec![Line::raw(name), Line::from(t.span(Role::Dim, says))]
        }
        _ => {
            let (role, says) = none(cx);
            vec![Line::from(t.span(role, says))]
        }
    }
}

fn project(cx: &Cx<'_>, one: &Project, name: &str, (column, width): (&str, u16)) -> Line<'static> {
    let t = cx.theme;
    let dim = |text: String| Line::from(t.span(Role::Dim, text));
    let room = usize::from(width);
    match column {
        // What cannot be chosen has no mark to click.
        CHOSEN if one.active.is_some() => Line::default(),
        CHOSEN => match cx.projects.chosen.contains(&one.project) {
            true => Line::from(t.span(Role::Accent, "[x]")),
            false => dim("[ ]".into()),
        },
        NAME => Line::raw(fmt::fit(name, room)),
        RUNS => Line::raw(fmt::number(one.runs)),
        LAST => match one.last_run_ms {
            None => dim("none".into()),
            Some(ms) if cx.width == Width::Compact => Line::raw(cx.facts.time.short(ms)),
            Some(ms) => Line::raw(cx.facts.time.when(ms)),
        },
        SIZE => Line::raw(takes(cx, one.bytes)),
        MARK => {
            let (text, role) = mark(cx, one);
            Line::from(t.span(role, fmt::fit(&text, room)))
        }
        _ => match (stays(cx, one), &one.folder) {
            (Some(why), _) => Line::from(t.span(Role::Warn, fmt::fit(why, room))),
            (None, Some(folder)) => dim(say::tail(&cx.facts.names.path(folder), room)),
            (None, None) => dim("not known".into()),
        },
    }
}

/// A row that does something: its name, its key and how much it is about now.
fn action(cx: &Cx<'_>, place: Place) -> (&'static str, &'static str, String) {
    if place == Place::ChooseTemporary {
        let all = cx.projects.temporary().count();
        let on = cx.projects.temporary();
        let on = on.filter(|one| cx.projects.chosen.contains(&one.project));
        let says = match (all, on.count()) {
            (0, _) => "none can go now".to_owned(),
            (_, on) if on == all => format!("{} chosen; again leaves them out", count(all)),
            _ => count(all),
        };
        return (CHOOSE, "a", format!("a   {says}"));
    }
    let chosen: Vec<&Project> = cx.projects.chosen().collect();
    let says = match (cx.projects.removing, chosen.len()) {
        (Some(n), _) => format!("removing {}…", count(n)),
        (None, 0) => "none is chosen".to_owned(),
        (None, n) => {
            let runs = chosen.iter().map(|one| one.runs).sum();
            let runs = fmt::count(runs, "run", "runs");
            let takes = takes(cx, bytes(chosen.iter().map(|one| one.bytes)));
            format!("{}, {runs}, {takes}; shows them first", count(n))
        }
    };
    (REMOVE, "X", format!("X   {says}"))
}

/// The cells of the longer name of the two rows.
pub(in crate::pages::setup) fn actions_width() -> u16 {
    widest([CHOOSE, REMOVE].map(str::to_owned).into_iter())
}

/// Why there is no project to list.
fn none(cx: &Cx<'_>) -> (Role, String) {
    match &cx.projects.list {
        List::NotRead => (Role::Dim, "Reading the projects…".into()),
        List::Failed(why) => (
            Role::Warn,
            format!("! The projects could not be read: {why}"),
        ),
        List::Read(_) => (
            Role::Dim,
            "fastgate keeps nothing of any project yet.".into(),
        ),
    }
}

/// What `/` looks in.
pub(super) fn find(setup: &Setup, cx: &Cx<'_>, place: Place) -> String {
    match place {
        Place::Project(at) => {
            let one = &cx.projects.all()[at];
            let folder = one.folder.as_deref().unwrap_or_default();
            let (id, mark) = (&one.project, mark(cx, one).0);
            format!("project {} {id} {mark} {folder}", setup.projects[at])
        }
        Place::ProjectSum => "projects".into(),
        Place::ChooseTemporary | Place::RemoveProjects => {
            format!("clean up projects {}", action(cx, place).0)
        }
        _ => format!("projects {}", none(cx).1),
    }
}

/// The command that shows the same as the row, which `c` copies. None of them removes anything.
pub(in crate::pages::setup) fn command(cx: &Cx<'_>, place: Place) -> String {
    const REMOVES: &str = "fastgate projects remove";
    match place {
        Place::Project(at) => format!("{REMOVES} {}", cx.projects.all()[at].project),
        Place::ChooseTemporary => format!("{REMOVES} --temporary"),
        Place::RemoveProjects if !cx.projects.chosen.is_empty() => {
            let ids: Vec<&str> = cx.projects.chosen.iter().map(String::as_str).collect();
            format!("{REMOVES} {}", ids.join(" "))
        }
        _ => "fastgate projects".into(),
    }
}

/// The project in full.
pub(in crate::pages::setup) fn detail(setup: &Setup, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
    let one = &cx.projects.all()[at];
    let runs = match one.last_run_ms {
        Some(ms) => {
            let runs = fmt::count(one.runs, "run", "runs");
            format!("{runs}, the last one {}", cx.facts.time.ago(ms))
        }
        None => "none is kept".into(),
    };
    let folder = one.folder.as_deref().map(|it| cx.facts.names.path(it));
    let mut said = vec![
        ("ID", one.project.clone()),
        ("Folder", folder.unwrap_or_else(|| "not known".into())),
        ("Runs", runs),
        (
            "Keeps",
            format!("{} in fastgate's home", takes(cx, one.bytes)),
        ),
    ];
    let marks = [
        (
            one.temporary,
            "Temporary",
            "Every folder of it is one for temporary files. It goes by itself 7 days after its last run.",
        ),
        (
            one.gone,
            "Gone",
            "No folder of it is there. One on a disk that is not mounted looks the same.",
        ),
        (
            one.half_removed,
            "Half removed",
            "A removal was stopped before its end. The next one, or a run on a later day, finishes it.",
        ),
    ];
    let marks = marks.iter().filter(|mark| mark.0);
    said.extend(marks.map(|(_, name, means)| (*name, (*means).to_owned())));
    said.extend(stays(cx, one).map(|why| ("Stays", why.clone())));
    const WIDE: u16 = 14;
    let mut lines = Vec::new();
    for (name, text) in &said {
        lines.extend(told_in(cx.theme, (name, text), (room.width, WIDE), 3));
    }
    let command = command(cx, Place::Project(at));
    lines.extend(commands(
        cx.theme,
        ("What would go", WIDE),
        &command,
        room.width,
    ));
    lines.truncate(room.rows.into());
    Detail::titled(cx, setup.projects[at].clone(), String::new(), lines)
}

/// What `?` says of the row.
pub(in crate::pages::setup) fn explain(cx: &Cx<'_>, place: Place) -> Vec<(String, String)> {
    let does = match place {
        Place::Project(_) => {
            "Space chooses it for a removal, or leaves it out again. Nothing goes before you say \
             yes in the box that X opens."
        }
        Place::ChooseTemporary => {
            "Chooses every project whose folders are all temporary ones, such as a trial's or a \
             test's. A second time leaves them out again."
        }
        Place::RemoveProjects => {
            "Shows what removing the chosen projects takes, and asks. Their own folders are never \
             touched, and an active project stays."
        }
        _ => return Vec::new(),
    };
    let mut said = vec![("What it does".to_owned(), does.to_owned())];
    if let Place::Project(at) = place {
        let why = stays(cx, &cx.projects.all()[at]);
        said.extend(why.map(|why| ("Stays".to_owned(), format!("{why}."))));
    }
    said.push(("Shows the same".to_owned(), command(cx, place)));
    said
}
