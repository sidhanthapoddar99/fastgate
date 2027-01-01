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
/// The days stand under at least so many lines of what the row wrote, when there are so many.
const FACTS: usize = 4;

pub(super) fn of(cx: &Cx<'_>, row: &Row, room: Room) -> Detail {
    let t = cx.theme;
    // What it wrote in a sentence, first and in bold, where other pages name their row.
    let mut lines = crate::widgets::details::lead(t, &title(cx, row, room.width), room.width);
    lines.extend(match row.what {
        What::Rest | What::Whole => about_disk(cx, row, room.width),
        _ => facts(cx, row, room.width),
    });
    let at = lines.len().min(said_rows(cx, row, room.width));
    lines.splice(at..at, ranges(cx, row, room.width));
    let days = each_day(cx, row, room.width.min(120));
    // The days say more than the last of the facts, so those give way to them.
    let free = usize::from(room.rows).checked_sub(days.len() + 1);
    if let Some(free) = free.filter(|free| *free >= FACTS.min(lines.len())) {
        lines.truncate(free);
        lines.push(Line::default());
        lines.extend(days);
    }
    lines.truncate(room.rows.into());
    Detail::details(Line::default(), lines)
}

/// The rows of the sentence that opens the box.
fn said_rows(cx: &Cx<'_>, row: &Row, width: u16) -> usize {
    wrapped(cx.theme, Role::Text, &title(cx, row, width), width).len()
}

/// The ranges that have no column in the table.
fn ranges(cx: &Cx<'_>, row: &Row, width: u16) -> Vec<Line<'static>> {
    let shown = super::columns::shown(cx);
    let others = super::columns::ranges(cx)
        .into_iter()
        .filter(|r| !shown.contains(r));
    let said: Vec<String> = others
        .map(|range| format!("{} {}", head(cx, range), row.wrote[place(range)].show()))
        .collect();
    match said.is_empty() {
        true => Vec::new(),
        false => told(cx.theme, "Other days", &said.join(", "), width, NAMES),
    }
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
    let held = match &row.folders {
        Amount::Unknown(why) => format!("{}: {why}", fmt::UNKNOWN),
        _ if row.held.is_empty() => "none".into(),
        _ => listed(&row.held.iter().map(folder).collect::<Vec<_>>(), room),
    };
    let folders = told(t, "Folders", &held, width, NAMES);
    // A folder that nobody uses is a warning, so it stands first.
    let warns = row.held.iter().any(|(_, f)| f.idle.is_some());
    let mut lines = match warns {
        true => folders.clone(),
        false => Vec::new(),
    };
    if let Some(bytes) = row.bytes.filter(|bytes| !bytes.is_empty()) {
        let shown = bytes.shown(fmt::disk);
        let text = format!(
            "{} to RAM, {} by reuse: {} off the SSD",
            shown.ram, shown.reused, shown.off_ssd
        );
        lines.extend(told(t, "Saved", &text, width, NAMES));
    }
    for (name, by) in [("By check", &row.targets), ("By worktree", &row.trees)] {
        if !by.is_empty() {
            lines.extend(told(t, name, &wrote(by), width, NAMES));
        }
    }
    if let Some(each) = a_run(row) {
        lines.push(label(t, "A run", NAMES, vec![Span::raw(each)]));
    }
    if row.targets.is_empty() && row.trees.is_empty() && row.what != What::Nobody {
        let why = match row.reused {
            0 => "nothing ran in these days",
            _ => "every pass was reused, so nothing was written",
        };
        lines.push(label(t, "Wrote", NAMES, vec![t.span(Role::Dim, why)]));
    }
    if !warns && !matches!(row.what, What::Check { .. }) {
        lines.extend(folders);
    }
    lines
}

/// `6.5 GB on average, over 138 runs`.
fn a_run(row: &Row) -> Option<String> {
    let runs = row.runs.filter(|runs| *runs > 0)?;
    let each = row.a_run.cell(|bytes| fmt::disk(bytes as u64));
    let each = each.unwrap_or_else(|| fmt::UNKNOWN.into());
    let of = match row.what {
        What::Project(_) => fmt::count(runs, "run", "runs"),
        _ => fmt::count(runs, "run of a check", "runs of a check"),
    };
    Some(format!("{each} on average, over {of}"))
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

/// As many as fit on one line, and how much the others are together. The first, which is the
/// largest or a warning, is always named, and the others are counted.
fn listed(parts: &[(String, Sum)], room: usize) -> String {
    const MOST: usize = 20;
    let warns = |of: &[(String, Sum)]| of.iter().filter(|(text, _)| text.starts_with('!')).count();
    let text = |shown: usize| {
        let (shown, rest) = parts.split_at(shown);
        let mut said: Vec<String> = shown.iter().map(|(text, _)| text.clone()).collect();
        if !rest.is_empty() {
            let all = together(rest.iter().map(|(_, sum)| *sum)).show(fmt::disk);
            let unused = match warns(rest) {
                0 => String::new(),
                n => format!(" ({n} unused)"),
            };
            said.push(format!("{} more{unused}, {all} together", rest.len()));
        }
        said.join(", ")
    };
    let least = parts.len().min(1);
    let most = (least..=parts.len().min(MOST)).rev().map(text);
    let fits = most.into_iter().find(|text| fmt::cells(text) <= room);
    fits.unwrap_or_else(|| text(least))
}

/// What the row is, and for the whole disk which one it is.
fn about_disk(cx: &Cx<'_>, row: &Row, width: u16) -> Vec<Line<'static>> {
    let says = match (&row.wrote[place(cx.range())], &row.what) {
        (Amount::Unknown(why), _) => format!("{}: {why}.", fmt::UNKNOWN),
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

/// What the row wrote, in which days, and how much a day where one line has room for that.
fn title(cx: &Cx<'_>, row: &Row, width: u16) -> String {
    let (name, verb) = match &row.what {
        What::Nobody => return "Build folders of no known project".into(),
        What::Project(_) | What::Tree(_) | What::Check { .. } => (row.name.clone(), "wrote"),
        What::Rest => ("Everything else".into(), "wrote"),
        What::Whole => (crate::say::first_up(&row.name), "took"),
    };
    let took = disk_took(cx, row);
    let bytes = match &row.wrote[place(cx.range())] {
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
    // What the whole disk took went to it, and a run's bytes can have gone to RAM.
    let to = if row.bytes.is_some() {
        " to the SSD"
    } else {
        ""
    };
    let said = format!("{name} {verb} {bytes}{to} {days}");
    let whole = format!("{said}{}", pace.unwrap_or_default());
    match fmt::cells(&whole) <= usize::from(width) {
        true => whole,
        false => said,
    }
}

/// `in 7 days`, or `today`.
fn when(cx: &Cx<'_>) -> String {
    match head(cx, cx.range()).as_str() {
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
    life::took(disk, &cx.facts.time, cx.range().window())
}

/// So much on each of `days`. Empty for one day, which is the number itself.
fn a_day(bytes: u64, days: u32, least: &str) -> Option<String> {
    let each = fmt::disk(bytes / u64::from(days.max(1)));
    (days > 1 && bytes > 0).then(|| format!(", {least}{each} a day"))
}

/// The days in which the disk was counted, which can be fewer than those of the runs or go back
/// further, and its average over them. With a part of a day missing there is none.
fn of_disk(cx: &Cx<'_>, row: &Row, took: &Took) -> (String, Option<String>) {
    let (w, time) = (cx.range().window(), &cx.facts.time);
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
    let bytes = row.wrote[place(cx.range())].bytes();
    let pace = bytes.filter(|_| !took.floor);
    (text, pace.and_then(|bytes| a_day(bytes, days, "")))
}

/// The average of a project's runs. A floor when some were not measured.
fn of_runs(cx: &Cx<'_>, row: &Row) -> Option<String> {
    let c = cx.commands().ok()?;
    let days = covered(c, &cx.facts.time, cx.range().window());
    let wrote = &row.wrote[place(cx.range())];
    let exact = !matches!(wrote, Amount::Of(sum) if !sum.exact());
    a_day(wrote.bytes()?, days, if exact { "" } else { "at least " })
}
