//! Under the table: what the row wrote in one sentence, for a project by target, by worktree and
//! in which build folders, and what was written on each of the last days.

use super::chart::each_day;
use super::columns::head;
use super::folders::Folder;
use super::life::{self, Took};
use super::rows::{Amount, Row, What, place, together};
use crate::cx::Cx;
use crate::fmt;
use crate::model::sum::Sum;
use crate::model::time::DAY_MS;
use crate::model::totals::covered;
use crate::pages::{Detail, Room};
use crate::theme::Role;
use crate::widgets::{label, told, wrapped};
use ratatui::text::{Line, Span};

/// The columns of the names.
const NAMES: u16 = 13;

pub(super) fn of(cx: &Cx<'_>, row: &Row, room: Room) -> Detail {
    let mut lines = match row.what {
        What::Project(_) | What::Nobody => facts(cx, row, room.width),
        _ => about_disk(cx, row, room.width),
    };
    let days = each_day(cx, row, room.width.min(120));
    if lines.len() + 1 + days.len() <= room.rows.into() {
        lines.push(Line::default());
        lines.extend(days);
    }
    lines.truncate(room.rows.into());
    Detail::new(cx, title(cx, row), "", lines)
}

/// By target, by worktree, and the build folders.
fn facts(cx: &Cx<'_>, row: &Row, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let room = usize::from(width.saturating_sub(NAMES));
    let wrote = |by: &[(String, Sum)]| {
        let text = |(name, sum): &(String, Sum)| (format!("{name} {}", sum.show(fmt::disk)), *sum);
        let by: Vec<(String, Sum)> = by.iter().map(text).collect();
        listed(&by, room)
    };
    let mut lines = Vec::new();
    if !row.targets.is_empty() {
        lines.extend(told(t, "By target", &wrote(&row.targets), width, NAMES));
        lines.extend(told(t, "By worktree", &wrote(&row.trees), width, NAMES));
    } else if row.what != What::Nobody {
        let why = match row.reused {
            0 => "nothing ran in these days",
            _ => "every pass was reused, so nothing was written",
        };
        lines.push(label(t, "By target", NAMES, vec![t.span(Role::Dim, why)]));
    }
    let held = match &row.folders {
        Amount::Unknown(why) => format!("{}: {why}", fmt::UNKNOWN),
        _ if row.held.is_empty() => "none".into(),
        _ => listed(&row.held.iter().map(folder).collect::<Vec<_>>(), room),
    };
    lines.extend(told(t, "Folders", &held, width, NAMES));
    lines
}

/// `slot-4 31 GB unused for 9 days`.
fn folder((name, folder): &(String, Folder)) -> (String, Sum) {
    let size = folder.sum();
    let held = format!("{name} {}", size.show(fmt::disk));
    let text = match folder.idle {
        Some(idle) => format!("! {held} unused for {}", idle.short()),
        None => held,
    };
    (text, size)
}

/// As many as fit on one line, and how much the others are together.
fn listed(parts: &[(String, Sum)], room: usize) -> String {
    const MOST: usize = 20;
    let text = |shown: usize| {
        let (shown, rest) = parts.split_at(shown);
        let mut said: Vec<String> = shown.iter().map(|(text, _)| text.clone()).collect();
        if !rest.is_empty() {
            let all = together(rest.iter().map(|(_, sum)| *sum)).show(fmt::disk);
            said.push(format!("{} more, {all} together", rest.len()));
        }
        said.join(", ")
    };
    let most = (0..=parts.len().min(MOST)).rev().map(text);
    let fits = most.into_iter().find(|text| fmt::cells(text) <= room);
    fits.unwrap_or_else(|| text(0))
}

/// What the row is, and for the whole disk which one it is.
fn about_disk(cx: &Cx<'_>, row: &Row, width: u16) -> Vec<Line<'static>> {
    let says = match (&row.wrote[place(cx.scope.range)], &row.what) {
        (Amount::Unknown(why), _) => format!("{}: {why}.", fmt::UNKNOWN),
        (_, What::Others(_)) => "The projects that the filter hides. p shows them again.".into(),
        (_, What::Rest) => "All that no fastgate run wrote: the desktop, downloads, editors, and \
                            builds that were started by hand."
            .into(),
        _ => "Everything that any program wrote to it, fastgate's runs included.".into(),
    };
    let mut lines = wrapped(cx.theme, Role::Text, &says, width);
    let disks = cx.disks().ok().filter(|_| row.what == What::Whole);
    if let Some((disks, v)) = disks.and_then(|d| Some((d, life::home(d).ok()?))) {
        let size = life::room(disks, "home").and_then(|(_, total)| total);
        let rate = v
            .write_rate
            .map(|rate| format!("{} a second now", fmt::disk(rate)));
        let is = [
            Some(v.name.clone()),
            v.model.clone(),
            size.map(fmt::disk),
            rate,
        ];
        let is: Vec<String> = is.into_iter().flatten().collect();
        lines.push(label(
            cx.theme,
            "The disk",
            NAMES,
            vec![Span::raw(is.join(", "))],
        ));
    }
    lines
}

/// What the row wrote, in which days, and how much a day.
fn title(cx: &Cx<'_>, row: &Row) -> String {
    let (name, verb) = match &row.what {
        What::Nobody => return "Build folders of no known project".into(),
        What::Project(_) => (row.name.clone(), "wrote"),
        What::Others(1) => ("The other project".into(), "wrote"),
        What::Others(n) => (format!("The other {n} projects"), "wrote"),
        What::Rest => ("Everything else".into(), "wrote"),
        What::Whole => (crate::say::first_up(&row.name), "took"),
    };
    let took = disk_took(cx, row);
    let bytes = match &row.wrote[place(cx.scope.range)] {
        Amount::Of(sum) if sum.unknown() => "an unknown amount".into(),
        Amount::Of(sum) if sum.known == 0 && sum.exact() => "nothing".into(),
        // Its runs may have written before the disk was counted, but all of its days are here.
        Amount::Of(sum) if sum.exact() || took.is_some_and(|took| !took.floor) => {
            fmt::disk(sum.known)
        }
        Amount::Of(sum) => format!("at least {}", fmt::disk(sum.known)),
        Amount::About(bytes) => format!("about {}", fmt::disk(*bytes)),
        Amount::Unknown(_) | Amount::Not => "an unknown amount".into(),
    };
    let (days, pace) = match took {
        Some(took) => of_disk(cx, row, &took),
        None => (when(cx), of_runs(cx, row)),
    };
    format!("{name} {verb} {bytes} {days}{}", pace.unwrap_or_default())
}

/// `in 7 days`, or `today`.
fn when(cx: &Cx<'_>) -> String {
    match head(cx, cx.scope.range).as_str() {
        "Today" => "today".into(),
        days => format!("in {days}"),
    }
}

/// What the disk took, for the rows that are worked out from it.
pub(super) fn disk_took(cx: &Cx<'_>, row: &Row) -> Option<Took> {
    if !matches!(row.what, What::Rest | What::Whole) {
        return None;
    }
    let disk = life::home(cx.disks().ok()?).ok()?;
    life::took(disk, &cx.facts.time, cx.scope.range.window())
}

/// So much on each of `days`. Empty for one day, which is the number itself.
fn a_day(bytes: u64, days: u32, least: &str) -> Option<String> {
    let each = fmt::disk(bytes / u64::from(days.max(1)));
    (days > 1 && bytes > 0).then(|| format!(", {least}{each} a day"))
}

/// The days in which the disk was counted, which can be fewer than those of the runs or go back
/// further, and its average over them. With a part of a day missing there is none.
fn of_disk(cx: &Cx<'_>, row: &Row, took: &Took) -> (String, Option<String>) {
    let (w, time) = (cx.scope.range.window(), &cx.facts.time);
    let runs = cx.commands().map_or(1, |c| covered(c, time, w));
    let days = match took.earlier(w) {
        0 => took.age + 1,
        // Not whole days: the evening after the last run before these days is one of them.
        _ => {
            let gone = cx.now_ms as f64 - took.since_ms as f64;
            ((gone / DAY_MS as f64).round() as u32).max(w.to + 1)
        }
    };
    let text = match () {
        () if took.earlier(w) > 0 => life::since(time, took.since_ms),
        () if days < runs => {
            let days = fmt::count(days.into(), "day", "days");
            format!("in the {days} it was counted")
        }
        () => when(cx),
    };
    let bytes = row.wrote[place(cx.scope.range)].bytes();
    let pace = bytes.filter(|_| !took.floor);
    (text, pace.and_then(|bytes| a_day(bytes, days, "")))
}

/// The average of a project's runs. A floor when some were not measured.
fn of_runs(cx: &Cx<'_>, row: &Row) -> Option<String> {
    let c = cx.commands().ok()?;
    let days = covered(c, &cx.facts.time, cx.scope.range.window());
    let wrote = &row.wrote[place(cx.scope.range)];
    let exact = !matches!(wrote, Amount::Of(sum) if !sum.exact());
    a_day(wrote.bytes()?, days, if exact { "" } else { "at least " })
}
