//! What to do in one project, in the order its report gives.

use super::{FINDINGS, LOCKFILE, WORST, cells, rows};
use crate::clean;
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::pages::{Column, Copied, Detail, Item, Room, RowKey, Section, Val};
use crate::say;
use crate::theme::Role;
use crate::widgets::details::{Button, Part, Shown, fitted, heading, lead, pressed};
use crate::widgets::{ends, told, wrapped};
use fastgate_status::{PackageAction as Act, Severity, WhatToDo};
use ratatui::text::Line;
use std::path::{Component, Path};

const WHAT: &str = "What to do";
const ENDS: &str = "Ends";
const AFTER_UPDATE: &str =
    "Another package's range can hold one back, so check again after the update.";

pub(super) fn section(cx: &Cx<'_>) -> Section {
    let mut columns = vec![
        Column::rest(WHAT),
        Column::left(WORST, 8),
        Column::right(ENDS, 5),
    ];
    if !cx.narrow() {
        // Only the findings' lockfile column gets a sort mark.
        columns.push(Column::left("Step lockfile", 20).headed(LOCKFILE));
    }
    Section::new(Some(WHAT.into()), true, columns)
}

fn title(step: &WhatToDo) -> String {
    let Some(p) = step.packages.first() else {
        return fmt::UNKNOWN.into();
    };
    let name = || clean::text(&p.package);
    match step.act {
        Act::Update => {
            let packages = fmt::count(step.packages.len() as u64, "package", "packages");
            format!("Update {packages}")
        }
        Act::Raise => match &step.parent {
            Some(parent) => format!("Raise {}", clean::text(parent)),
            None => format!("Raise the package that asks for {}", name()),
        },
        Act::Remove => format!("Remove {} {}", name(), clean::text(&p.version)),
        Act::Wait => format!("No fix yet for {} {}", name(), clean::text(&p.version)),
    }
}

/// What the list of projects says to do first.
pub(super) fn first(cx: &Cx<'_>, step: &WhatToDo) -> String {
    let what = match (step.act, cx.width) {
        (Act::Wait, _) => return title(step),
        (Act::Update, Width::Compact) => "Update".to_owned(),
        _ => title(step),
    };
    format!("{what}, ends {}", fmt::number(step.findings as u64))
}

pub(super) fn item(at: usize, step: &WhatToDo) -> Item {
    let what = title(step);
    // An update stays the same row when its number of packages changes.
    let target = match step.act {
        Act::Update => "update",
        _ => &what,
    };
    let key = RowKey(format!("step:{}\u{1f}{target}", step.lockfile));
    let worst = step.severity.map_or(fmt::UNKNOWN, Severity::word);
    let mut find = format!("{what} {worst} {}", step.lockfile);
    for package in &step.packages {
        find.push(' ');
        find.push_str(&package.package);
        find.push(' ');
        find.push_str(&package.version);
    }
    // Every sort keeps the report's order, leaving the key free to follow a step across reads.
    let rank = at as u64;
    let vals = FINDINGS.iter().map(|sort| match sort.largest_first {
        true => Val::Num(u64::MAX - rank),
        false => Val::Num(rank),
    });
    Item {
        key,
        group: 0,
        find: find.to_lowercase(),
        vals: vals.collect(),
    }
}

pub(super) fn cell(cx: &Cx<'_>, step: &WhatToDo, column: &str, width: u16) -> Line<'static> {
    match column {
        WHAT => Line::raw(title(step)),
        WORST => Line::from(match step.severity {
            Some(s) => cx.theme.span(cells::rated(s), s.word()),
            None => cx.theme.span(Role::Dim, fmt::UNKNOWN),
        }),
        ENDS if step.act == Act::Wait => Line::raw("0"),
        ENDS => Line::raw(fmt::number(step.findings as u64)),
        _ => Line::raw(say::tail(&clean::text(&step.lockfile), width.into())),
    }
}

fn outcome(step: &WhatToDo) -> String {
    let n = fmt::count(step.findings as u64, "finding", "findings");
    let ends = if step.act == Act::Wait { "" } else { "Ends " };
    let Some(severity) = step.severity else {
        return format!("{ends}{n} of unknown severity");
    };
    let worst = if step.findings > 1 { "the worst " } else { "" };
    format!("{ends}{n}, {worst}{}", severity.word())
}

/// Keep each package and its versions together, with a line for what did not fit.
fn packages(cx: &Cx<'_>, step: &WhatToDo, width: u16, rows: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if rows == 0 {
        return lines;
    }
    for (at, p) in step.packages.iter().enumerate() {
        let text = cells::brief(&p.package, &p.version, p.to.as_deref());
        let text = clean::text(&text);
        let next = wrapped(cx.theme, Role::Text, &text, width);
        let left = step.packages.len() - at;
        if lines.len() + next.len() + usize::from(left > 1) <= rows {
            lines.extend(next);
            continue;
        }
        // Even the first package may be wider than the whole box.
        let hidden = if at == 0 {
            lines.push(Line::raw(fmt::fit(&text, width.into())));
            left - 1
        } else {
            left
        };
        if hidden > 0 && lines.len() < rows {
            let more = format!("and {hidden} more");
            lines.push(Line::from(cx.theme.span(Role::Dim, more)));
        }
        break;
    }
    lines
}

/// A short box puts the command first and gives the packages the lines it leaves.
fn compact(
    cx: &Cx<'_>,
    step: &WhatToDo,
    mut lines: Vec<Line<'static>>,
    width: u16,
    left: usize,
) -> Vec<Part> {
    if lines.len() > left {
        lines.truncate(left);
        if let Some(mut last) = lines.pop() {
            last.push_span("…");
            let button = Line::from(Button::Copy.spans(cx.theme, true));
            lines.push(ends(last, button, width));
        }
    }
    let names = packages(cx, step, width, left - lines.len());
    vec![(0, lines), (1, names)]
}

fn body(cx: &Cx<'_>, step: &WhatToDo, width: u16, left: usize) -> Vec<Part> {
    let t = cx.theme;
    let reserved = step.packages.len().min(2).min(left);
    let mut spare = left - reserved;
    let how = if let Some(text) = &step.command {
        let shown = Shown::Command { text, note: None };
        let lines = pressed(t, shown.lines(t, width), Button::Copy, (width, 0));
        let note = wrapped(t, Role::Dim, AFTER_UPDATE, width);
        if lines.len() + 1 + note.len() > spare {
            return compact(cx, step, lines, width, left);
        }
        let mut how = vec![heading(t, "In the lockfile's folder", width)];
        how.extend(lines);
        how.extend(note);
        how
    } else {
        wrapped(t, Role::Text, advice(step.act), width)
    };
    let mut take = |lines: Vec<Line<'static>>| {
        if lines.len() > spare {
            return Vec::new();
        }
        spare -= lines.len();
        lines
    };
    let how = take(how);
    let lock = take(told(t, "Lockfile", &clean::text(&step.lockfile), width, 10));
    let needed = match step.development {
        true => take(told(t, "Needed", "only for development", width, 10)),
        false => Vec::new(),
    };
    let names = packages(cx, step, width, spare + reserved);
    vec![(1, names), (1, lock), (1, needed), (1, how)]
}

fn advice(act: Act) -> &'static str {
    match act {
        Act::Update => AFTER_UPDATE,
        Act::Raise => "Choose a newer version of the dependency that allows this change.",
        Act::Wait => "The project can accept this with a reason and an end date.",
        Act::Remove => "This package was published to do harm.",
    }
}

fn gate(cx: &Cx<'_>, step: &WhatToDo) -> Line<'static> {
    let (role, gate) = match step.red {
        true => (Role::Bad, "Makes the gate red"),
        false => (Role::Text, "Does not make the gate red"),
    };
    Line::from(cx.theme.span(role, gate))
}

pub(super) fn detail(cx: &Cx<'_>, step: &WhatToDo, room: Room) -> Detail {
    let t = cx.theme;
    let width = room.width;
    let rows = usize::from(room.rows);
    let mut heading = lead(t, &title(step), width);
    let mut summary = wrapped(t, Role::Text, &outcome(step), width);
    if step.command.is_some() && heading.len() + summary.len() >= rows {
        summary.clear();
        heading.truncate(rows.saturating_sub(1));
    }
    let left = rows.saturating_sub(heading.len() + summary.len());
    let mut parts = vec![(0, heading), (0, summary)];
    parts.extend(body(cx, step, width, left));
    Detail::details(gate(cx, step), fitted(parts, rows))
}

fn no_command(act: Act) -> &'static str {
    match act {
        Act::Update => "There is no single command for this update.",
        Act::Raise => "There is no single command to raise this dependency.",
        Act::Wait => "There is no known fix yet.",
        Act::Remove => "Remove this harmful package from the project by hand.",
    }
}

pub(super) fn copy(cx: &Cx<'_>, step: &WhatToDo) -> Copied {
    let Some(text) = &step.command else {
        return Copied::Nothing(no_command(step.act).into());
    };
    let project = cx.vulnerabilities().ok().and_then(|all| rows::one(cx, all));
    let lock = Path::new(&step.lockfile);
    let relative = lock.components().all(|c| matches!(c, Component::Normal(_)));
    let Some(project) = project.filter(|_| relative && lock.file_name().is_some()) else {
        return Copied::Nothing("The lockfile's folder is unknown.".into());
    };
    // A package command needs this exact folder. The usual worktree copy would leave out
    // the cd even in a subfolder that has a lockfile of its own.
    let file = Path::new(&project.root).join(lock);
    let folder = file.parent().and_then(Path::to_str);
    let folder = folder.filter(|dir| !fastgate_base::plain::needs_cleaning(dir));
    match folder.and_then(|dir| crate::copy::in_folder(text, dir)) {
        Some(line) => Copied::whole(line),
        None => Copied::Nothing("The lockfile's folder cannot be copied.".into()),
    }
}
