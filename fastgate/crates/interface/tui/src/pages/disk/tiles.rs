//! The key numbers: what fastgate wrote, what the whole disk took, its wear, and the build
//! folders.

pub(super) mod storage;

use super::columns::head;
use super::folders::Folder;
use super::life;
use super::rows::{Row, together};
use crate::cx::{Cx, Gap};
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

/// `rows`: those of the page, which say what the folders of an open project hold.
pub(super) fn tiles(cx: &Cx<'_>, rows: &[Row]) -> Vec<Tile> {
    let range = cx.range();
    let before = match range {
        Range::Today => "Yesterday".to_owned(),
        _ => head(cx, range),
    };
    // A title starts with a capital, and a name keeps its own letters, so the day comes first.
    let disk = match cx.disks().ok().and_then(life::among_more) {
        Some(disk) => fmt::fit(&disk.name, 10),
        None => "whole disk".to_owned(),
    };
    let widths = widths(cx);
    let room = widths.map(|width: u16| usize::from(width.saturating_sub(4)));
    let parts = [
        (label(cx, "Today", room[0]), ours_today(cx, room[0])),
        (
            titled("Today", &disk, "Whole disk", room[1]),
            whole_today(cx, room[1]),
        ),
        (label(cx, &before, room[2]), ours_in(cx, range, room[2])),
        match cx.scope.opened() {
            true => ("Unused builds".into(), unused(cx, rows)),
            false => ("Disk wear".into(), wear(cx, room[3])),
        },
        ("Build folders".into(), build_folders(cx, rows, room[4])),
    ];
    let shown = parts
        .into_iter()
        .zip(widths)
        .filter(|(_, width)| *width > 0);
    shown
        .map(|((label, (value, context)), _)| Tile {
            label,
            value,
            context,
        })
        .collect()
}

/// Five tiles where the row holds them at their own widths, else four without the range's own,
/// which the list's columns also give. Four that the row does not hold each take an even share.
fn widths(cx: &Cx<'_>) -> [u16; 5] {
    const WIDE: [u16; 5] = [28, 20, 29, 25, 18];
    const SMALL: [u16; 4] = [28, 18, 20, 18];
    // These are whole tiles, and the check takes `Tile` widths, two cells more than their words.
    let holds = |widths: &[u16]| cx.tiles_hold(&widths.iter().map(|w| w - 2).collect::<Vec<_>>());
    // What the row has beyond these widths goes to each tile alike, as the frame gives it.
    let spread = |widths: &[u16]| {
        let count = u16::try_from(widths.len()).unwrap_or(1);
        let row = (cx.wide + 2).saturating_sub(count - 1);
        let extra = row.saturating_sub(widths.iter().sum()) / count;
        widths.iter().map(|w| w + extra).collect::<Vec<_>>()
    };
    if holds(&WIDE) {
        let w = spread(&WIDE);
        return [w[0], w[1], w[2], w[3], w[4]];
    }
    let [a, b, c, d] = match holds(&SMALL) {
        true => {
            let w = spread(&SMALL);
            [w[0], w[1], w[2], w[3]]
        }
        false => [u16::try_from(cx.tile_room(4)).unwrap_or(u16::MAX) + 4; 4],
    };
    [a, b, 0, c, d]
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
    let all = total(days(c, cx.scope.project(), w));
    if all.written.of == 0 {
        let why = match all.reused {
            0 => ["no run in this time", "no run"],
            _ => ["every pass was reused", "all reused"],
        };
        return (Line::raw(fmt::disk(0)), Line::raw(say::fitting(&why, room)));
    }
    let known = all.written.known;
    say::sum(cx.theme, &all.written, fmt::disk, room, || context(known))
}

/// Whose numbers these are, and of which days: `Today, fastgate`, or the open project's name.
fn label(cx: &Cx<'_>, when: &str, room: usize) -> String {
    let project = cx.scope.project();
    let name = project.map_or_else(|| "fastgate".into(), |id| cx.facts.names.project(id));
    titled(when, &name, when, room)
}

/// `when, whose`, or `short` where the tile has no room for both.
fn titled(when: &str, whose: &str, short: &str, room: usize) -> String {
    let long = format!("{when}, {whose}");
    match fmt::cells(&long) <= room {
        true => long,
        false => short.to_owned(),
    }
}

fn ours_today(cx: &Cx<'_>, room: usize) -> Told {
    let w = Range::Today.window();
    written(cx, w, room, |known| {
        let share = life::beside(cx, w).and_then(|took| {
            let (ours, whole) = life::part(&Sum::exactly(known), Ok(took.bytes))?;
            Ok((took, fmt::percent(ours, whole).unwrap_or_default()))
        });
        let texts = match share {
            Ok((took, share)) if took.earlier(w) == 0 => {
                let short = [format!("{share} of the disk"), format!("{share} of disk")];
                vec![
                    format!("{share} of the whole disk"),
                    short[0].clone(),
                    short[1].clone(),
                ]
            }
            Ok((took, share)) => {
                let since = cx.facts.time.short(took.since_ms);
                let long = format!("{share} of the disk since {since}");
                vec![long, format!("{share} since {since}"), ELSEWHERE.into()]
            }
            Err((few, _)) => vec![format!("share unknown: {few}"), "share unknown".into()],
        };
        say::fitting(&texts, room)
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
    written(cx, w, room, |known| {
        let text = match (days, began) {
            // The first day that was counted, from the moment the counting began.
            (1, Some((ms, age))) if w.holds(age) => format!("counted {}", life::since(time, ms)),
            (1, _) => "the whole day".into(),
            (n, _) => format!("{} a day", fmt::disk(known / u64::from(n))),
        };
        say::fitting(&[text.as_str(), ELSEWHERE], room)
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
    let short = format!("{} ever", fmt::disk(wear.written));
    (
        value,
        Line::raw(say::fitting(&[ever, written, short], room)),
    )
}

/// The build folders of the open project that no run used for a week.
fn unused(cx: &Cx<'_>, rows: &[Row]) -> Told {
    if let Err(gap) = cx.builds() {
        return (Line::from(widgets::gap(cx.theme, &gap)), Line::default());
    }
    let idle = held(rows).filter(|folder| folder.idle.is_some());
    let (bytes, count) = summed(idle);
    match count {
        0 => (Line::raw("none"), Line::raw("each used in 7 days")),
        _ => (
            Line::from(
                cx.theme
                    .span(Role::Warn, format!("! {}", bytes.show(fmt::disk))),
            ),
            Line::raw(format!("in {}", fmt::count(count, "worktree", "worktrees"))),
        ),
    }
}

fn held(rows: &[Row]) -> impl Iterator<Item = &Folder> {
    rows.iter()
        .flat_map(|row| &row.held)
        .map(|(_, folder)| folder)
}

fn summed<'a>(folders: impl Iterator<Item = &'a Folder>) -> (Sum, u64) {
    let sizes: Vec<Sum> = folders.map(Folder::sum).collect();
    let count = sizes.len() as u64;
    (together(sizes.into_iter()), count)
}

/// What the build folders hold: those of the open project, or of all with the room that is left.
fn build_folders(cx: &Cx<'_>, rows: &[Row], room: usize) -> Told {
    if let (true, Ok(_)) = (cx.scope.opened(), cx.builds()) {
        let (bytes, count) = summed(held(rows));
        let places = fmt::count(count, "worktree", "worktrees");
        return match count {
            0 => (Line::raw("none"), Line::default()),
            _ => (
                Line::raw(bytes.show(fmt::disk)),
                Line::raw(say::fitting(&[format!("in {places}"), places], room)),
            ),
        };
    }
    let free = free(cx, room);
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
fn free(cx: &Cx<'_>, room: usize) -> Line<'static> {
    let disks = cx.disks().ok();
    let Some((free, total)) = disks.and_then(|d| life::room(d, "folder")) else {
        return Line::raw("room unknown");
    };
    let bytes = fmt::disk(free);
    match total.is_some_and(|total| (free as f64) < total as f64 * LITTLE) {
        true => Line::from(cx.theme.span(Role::Warn, format!("! {bytes} free"))),
        false => Line::raw(say::fitting(
            &[format!("{bytes} is free"), format!("{bytes} free")],
            room,
        )),
    }
}
