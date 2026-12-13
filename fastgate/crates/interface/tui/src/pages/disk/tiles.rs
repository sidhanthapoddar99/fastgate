//! The key numbers: what fastgate wrote, what the whole disk took, its wear, and the build
//! folders.

use super::columns::head;
use super::life;
use crate::cx::{Cx, Gap, Width};
use crate::fmt;
use crate::model::sum::Sum;
use crate::model::totals::{Range, Window, covered, days, total};
use crate::pages::{Tile, Told};
use crate::say;
use crate::theme::Role;
use crate::widgets;
use fastgate_status::Part;
use ratatui::text::Line;

/// Where the reason stands when it does not fit under a number.
const ELSEWHERE: &str = "? says why";
/// Under this share of the disk, the room left is a warning.
const LITTLE: f64 = 0.05;

pub(super) fn tiles(cx: &Cx<'_>) -> Vec<Tile> {
    let range = cx.scope.range;
    let before = match range {
        Range::Today => " yesterday".to_owned(),
        _ => format!(", {}", head(cx, range)),
    };
    let disk = match cx.disks().ok().and_then(life::among_more) {
        Some(disk) => format!("{} today", fmt::fit(&disk.name, 10)),
        None => "whole disk today".to_owned(),
    };
    // The sizes are those of every project, also while one is chosen.
    let held = match cx.scope.project {
        None => "build folders",
        Some(_) => "all folders",
    };
    let widths = match cx.width {
        Width::Compact => [28, 18, 0, 18, 16],
        _ => [28, 20, 29, 25, 18],
    };
    let room = widths.map(|width: u16| usize::from(width.saturating_sub(2)));
    let parts = [
        (label(cx, " today", room[0]), ours_today(cx, room[0])),
        (disk, whole_today(cx, room[1])),
        (label(cx, &before, room[2]), ours_in(cx, range, room[2])),
        ("disk wear".into(), wear(cx, room[3])),
        (held.into(), build_folders(cx)),
    ];
    let shown = parts
        .into_iter()
        .zip(widths)
        .filter(|(_, width)| *width > 0);
    shown
        .map(|((label, (value, context)), width)| Tile {
            label,
            value,
            context,
            width,
        })
        .collect()
}

/// Not known, with the reason when that fits.
fn lost(cx: &Cx<'_>, gap: &Gap, room: usize) -> Told {
    let why = say::fitting(&[gap.why(), ELSEWHERE], room);
    (Line::from(widgets::gap(cx.theme, gap)), Line::raw(why))
}

fn unknown(cx: &Cx<'_>, why: &str, room: usize) -> Told {
    lost(cx, &Gap::Unknown(why.into()), room)
}

/// What targets wrote, with how many target runs the sum misses, or with `context` when it misses
/// none.
fn written(cx: &Cx<'_>, w: Window, room: usize, context: impl FnOnce(u64) -> String) -> Told {
    let c = match cx.commands() {
        Ok(c) => c,
        Err(gap) => return lost(cx, &gap, room),
    };
    let all = total(days(c, cx.scope.project.as_deref(), w));
    if all.written.of == 0 {
        let why = match all.reused {
            0 => "no run in this time",
            _ => "every pass was reused",
        };
        return (Line::raw(fmt::disk(0)), Line::raw(why));
    }
    let known = all.written.known;
    say::sum(cx.theme, &all.written, fmt::disk, room, || context(known))
}

/// Whose numbers these are, and of which days: `fastgate today`, or the chosen project's.
fn label(cx: &Cx<'_>, when: &str, room: usize) -> String {
    let project = cx.scope.project.as_deref();
    let name = project.map_or_else(|| "fastgate".into(), |id| cx.facts.names.project(id));
    fmt::fit(&name, room.saturating_sub(fmt::cells(when))) + when
}

fn ours_today(cx: &Cx<'_>, room: usize) -> Told {
    let w = Range::Today.window();
    written(cx, w, room, |known| {
        let share = life::beside(cx, w).and_then(|took| {
            let (ours, whole) = life::part(&Sum::exactly(known), Ok(took.bytes))?;
            Ok((took, fmt::percent(ours, whole).unwrap_or_default()))
        });
        match share {
            Ok((took, share)) if took.earlier(w) == 0 => format!("{share} of the whole disk"),
            Ok((took, share)) => {
                let since = cx.facts.time.short(took.since_ms);
                format!("{share} of the disk since {since}")
            }
            Err((few, _)) => format!("share unknown: {few}"),
        }
    })
}

/// The range looked at, or yesterday when that is today.
fn ours_in(cx: &Cx<'_>, range: Range, room: usize) -> Told {
    let w = match range {
        Range::Today => range.before(),
        _ => range.window(),
    };
    let time = &cx.facts.time;
    let c = cx.commands().ok();
    let began = c.and_then(|c| c.oldest_ms);
    let began = began.and_then(|ms| Some((ms, time.age(ms)?)));
    if began.is_some_and(|(_, age)| age < w.from) {
        return unknown(cx, "not counted yet", room);
    }
    let days = c.map_or(1, |c| covered(c, time, w));
    written(cx, w, room, |known| match (days, began) {
        // The first day that was counted, from the moment the counting began.
        (1, Some((ms, age))) if w.holds(age) => format!("counted {}", life::since(time, ms)),
        (1, _) => "the whole day".into(),
        (n, _) => format!("{} a day", fmt::disk(known / u64::from(n))),
    })
}

fn whole_today(cx: &Cx<'_>, room: usize) -> Told {
    let disks = match cx.disks() {
        Ok(disks) => disks,
        Err(gap) => return lost(cx, &gap, room),
    };
    let time = &cx.facts.time;
    let w = Range::Today.window();
    let took = life::home(disks)
        .and_then(|disk| life::took(disk, time, w).ok_or_else(|| "not counted yet".into()));
    match took {
        Err(why) => unknown(cx, &why, room),
        Ok(took) => {
            let bytes = fmt::disk(took.bytes);
            let value = match took.floor {
                true => say::fitting(&[format!("at least {bytes}"), format!("{bytes}+")], room),
                false => bytes,
            };
            let since = life::since(time, took.since_ms);
            let since = say::fitting(&[since.as_str(), ELSEWHERE], room);
            (Line::raw(value), Line::raw(since))
        }
    }
}

/// How much of its life the disk says is used, and what was ever written to it.
fn wear(cx: &Cx<'_>, room: usize) -> Told {
    let disk = match cx.disks() {
        Ok(disks) => life::home(disks),
        Err(gap) => return lost(cx, &gap, room),
    };
    let wear = match disk.map(|disk| &disk.wear) {
        Ok(Part::Read(wear)) => wear,
        Ok(part) => return unknown(cx, part.why().unwrap_or(ELSEWHERE), room),
        Err(why) => return unknown(cx, &why, room),
    };
    let used = format!("{}% used", wear.percent_used);
    let value = match wear.percent_used {
        100.. => Line::from(cx.theme.span(Role::Warn, format!("! {used}"))),
        _ => Line::raw(used),
    };
    let written = format!("{} written", fmt::disk(wear.written));
    let ever = format!("{written}, ever");
    (value, Line::raw(say::fitting(&[ever, written], room)))
}

fn build_folders(cx: &Cx<'_>) -> Told {
    let free = free(cx);
    match cx.builds() {
        Ok(builds) => {
            let more = if builds.unknown.is_empty() { "" } else { "+" };
            let value = match builds.bytes {
                0 if more.is_empty() => "none".to_owned(),
                bytes => format!("{}{more}", fmt::disk(bytes)),
            };
            (Line::raw(value), free)
        }
        Err(gap) => (Line::from(widgets::gap(cx.theme, &gap)), free),
    }
}

/// The room left on the disk of the folder in view, with a warning when it is little.
fn free(cx: &Cx<'_>) -> Line<'static> {
    let disks = cx.disks().ok();
    let Some((free, total)) = disks.and_then(|d| life::room(d, "folder")) else {
        return Line::raw("room unknown");
    };
    let bytes = fmt::disk(free);
    match total.is_some_and(|total| (free as f64) < total as f64 * LITTLE) {
        true => Line::from(cx.theme.span(Role::Warn, format!("! {bytes} free"))),
        false => Line::raw(format!("{bytes} is free")),
    }
}
