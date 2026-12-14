//! The key numbers: the best single change, how many there are, and what runs cost in a day.

use super::rules::{Evidence, Suggestion, WEEK, Week, about, about_bytes};
use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::model::sum::Sum;
use crate::model::totals::parts as parts_of_runs;
use crate::pages::{Tell, Told};
use crate::say;
use crate::widgets::dash;
use ratatui::text::Line;

pub(super) fn parts<'a>(cx: &Cx<'_>) -> [(&'static str, u16, Tell<Suggestion, Week<'a>>); 4] {
    // Tiles the row does not hold at their own widths each take an even share of it, which is
    // what the frame then draws.
    let even = u16::try_from(cx.tile_room(4)).unwrap_or(u16::MAX) + 2;
    let ([first, second, third, last], spent) = match () {
        () if cx.tiles_hold(&WIDE) => (WIDE, "Time spent on runs"),
        () if cx.tiles_hold(&SMALL) => (SMALL, "Time on runs"),
        () => ([even; 4], "Time on runs"),
    };
    [
        ("Best single change", first, best),
        ("Suggestions", second, many),
        (spent, third, time),
        ("Written by runs", last, written),
    ]
}

const WIDE: [u16; 4] = [29, 25, 26, 29];
const SMALL: [u16; 4] = [22, 15, 15, 28];

fn best(cx: &Cx<'_>, rows: &[Suggestion], _: &Week<'_>, room: usize) -> Told {
    let Some(s) = rows.first() else {
        return (Line::from(dash(cx.theme)), Line::default());
    };
    let saves = &s.saves;
    let gb = |bytes: u64| format!("~{}", fmt::disk(about_bytes(bytes)));
    // Where the words do not fit, `a day` goes first and then `saves`.
    let value = match (saves.time, saves.bytes, saves.once) {
        (Some(ms), _, _) => say::fitting(
            &[
                format!("saves ~{} a day", about(ms)),
                format!("~{} a day", about(ms)),
                format!("~{}/day", about(ms)),
            ],
            room,
        ),
        (None, Some(bytes), _) => say::fitting(
            &[
                format!("saves {} a day", gb(bytes)),
                format!("{} a day", gb(bytes)),
                format!("{}/day", gb(bytes)),
            ],
            room,
        ),
        (None, None, Some(once)) => format!("frees {}", fmt::disk(once)),
        _ => "not measured".into(),
    };
    let and = saves.time.and(saves.bytes);
    // The place, then its own part, as the list's Where column gives way.
    let texts = match and {
        Some(bytes) => vec![
            format!("and {} of writes", gb(bytes)),
            format!("+{} writes", gb(bytes)),
        ],
        None => vec![s.place.clone(), super::cells::place(s, 0)],
    };
    (Line::raw(value), Line::raw(say::fitting(&texts, room)))
}

fn many(_: &Cx<'_>, rows: &[Suggestion], week: &Week<'_>, room: usize) -> Told {
    let n = rows.len();
    let (value, context) = match &week.missing {
        Ok(_) if n == 0 => ("0".into(), ["", ""].map(str::to_owned)),
        Ok(_) => {
            let strong = rows.iter().filter(|s| s.evidence == Evidence::Strong);
            let strong = strong.count();
            let context = [
                format!("{strong} on strong evidence"),
                format!("{strong} are strong"),
            ];
            (n.to_string(), context)
        }
        // The rules of this page still ran, so there may be more.
        Err(gap) => {
            let value = match n {
                0 => "none so far".to_owned(),
                n => format!("{n}+"),
            };
            let context = match gap {
                Gap::Reading => ["more are being read", "still reading"],
                _ => ["the stored ones unread", "more unread"],
            };
            (value, context.map(str::to_owned))
        }
    };
    (Line::raw(value), Line::raw(say::fitting(&context, room)))
}

/// No number, and why: nothing ran, or this is missing from what did.
fn nothing(cx: &Cx<'_>, week: &Week<'_>, why: &[&str], room: usize) -> Told {
    let why = match week.ran() {
        0 => &["no run in 7 days", "no run"],
        _ => why,
    };
    (
        Line::from(dash(cx.theme)),
        Line::raw(say::fitting(why, room)),
    )
}

fn time(cx: &Cx<'_>, _: &[Suggestion], week: &Week<'_>, room: usize) -> Told {
    if week.time == 0 {
        // Those that were stopped or could not run have no time that counts.
        let why = ["no run came to a result", "no result yet", "no result"];
        return nothing(cx, week, &why, room);
    }
    let (sum, unknown) = parts_of_runs(week.c, cx.scope.project.as_deref(), WEEK.window());
    let all = sum.waited_ms + sum.ready_ms + sum.built_ms + sum.tested_ms + sum.finished_ms;
    let context = match fmt::percent(sum.built_ms, all) {
        // Runs of plain commands cannot tell a build from the rest.
        _ if sum.built_ms == 0 => [
            "no build was named".into(),
            "no build".into(),
            "no build".into(),
        ],
        Some(share) => {
            // Some runs could not tell their parts, so this is the share of the others.
            let about = if unknown > 0 { "~" } else { "" };
            [
                format!("{about}{share} of it building"),
                format!("{about}{share} building"),
                format!("{about}{share} built"),
            ]
        }
        None => [String::new(), String::new(), String::new()],
    };
    (
        Line::raw(format!("{} a day", about(week.time))),
        Line::raw(say::fitting(&context, room)),
    )
}

fn written(cx: &Cx<'_>, _: &[Suggestion], week: &Week<'_>, room: usize) -> Told {
    if week.written.of == 0 {
        let reused = week.speed.iter().any(|r| r.totals.reused > 0);
        let why: &[&str] = match reused {
            true => &["every pass was reused", "all reused"],
            false => &["no target ran", "none ran"],
        };
        return nothing(cx, week, why, room);
    }
    let a_day = Sum {
        known: week.written.known / u64::from(week.days),
        ..week.written
    };
    // With room for the + of a floor after it.
    let show = |bytes| {
        let disk = fmt::disk(bytes);
        say::fitting(
            &[format!("{disk} a day"), format!("{disk}/day")],
            room.saturating_sub(1),
        )
    };
    say::sum(cx.theme, &a_day, show, room, || "to disk".into())
}
