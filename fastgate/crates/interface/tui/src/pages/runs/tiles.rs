//! The key numbers: the last run, then the runs of the range as a whole. They come from the
//! totals of the days, because the list holds only the newest commands.

use crate::cx::{Cx, Width};
use crate::fmt::{self, UNKNOWN};
use crate::model::runs::{outcome, run_ended, run_name};
use crate::model::speed::{ENOUGH, spread_middle};
use crate::model::totals::{Outcomes, Totals, days, outcomes, total, wholes};
use crate::pages::{self, Tell, Tile, Told};
use crate::say::{self, fitting};
use fastgate_status::Commands;
use ratatui::text::{Line, Span};

/// What the tiles are made of.
struct Sums<'a> {
    c: &'a Commands,
    days: Totals,
}

pub(in crate::pages) fn tiles(cx: &Cx<'_>) -> Vec<Tile> {
    let of = |c| days(c, cx.scope.project(), cx.range().window());
    let sums = cx.commands().map(|c| Sums {
        c,
        days: total(of(c)),
    });
    // The tiles span the page, so they follow its width and not the list's.
    let small = cx.page == Width::Compact;
    let width = |small_one: u16, wide: u16| if small { small_one } else { wide };
    // The first stands one column from the edge and the last ends one before it.
    let parts: [(&str, u16, Tell<(), Sums<'_>>); 5] = [
        ("Last run", width(22, 29), last),
        ("Runs", width(17, 24), runs),
        ("Usual whole time", width(18, 23), usual),
        ("Written to disk", width(22, 23), written),
        ("Tests not repeated", 20, saved),
    ];
    // The list of projects says of each how it ran last.
    let (from, to) = match (cx.lists_projects(), small) {
        (true, _) => (1, 5),
        (false, true) => (0, 4),
        (false, false) => (0, 5),
    };
    let mut parts = parts[from..to].to_vec();
    // Tiles the row does not hold at their own widths each take an even share of it, which is
    // what the frame then draws.
    let widths: Vec<u16> = parts.iter().map(|part| part.1).collect();
    if !cx.tiles_hold(&widths) {
        // Short titles leave the numbers room; the one that says what reuse gives stays whole.
        for part in &mut parts {
            part.0 = match part.0 {
                "Usual whole time" => "Usual time",
                "Written to disk" => "Written",
                other => other,
            };
        }
        let titles: Vec<&str> = parts.iter().map(|part| part.0).collect();
        let rooms = cx.tile_rooms(&titles);
        parts
            .iter_mut()
            .zip(rooms)
            .for_each(|(part, room)| part.1 = room);
    }
    pages::tiles(cx, &[], &sums, &parts)
}

/// The newest run of the project, whatever the range is.
fn last(cx: &Cx<'_>, _: &[()], _: &Sums<'_>, room: usize) -> Told {
    let Some(run) = cx.runs().iter().find(|r| cx.shows_run(r)) else {
        if !cx.runs_listed_here() {
            return (Line::raw("…"), Line::raw(fitting(&["still reading"], room)));
        }
        let words = fitting(&["no run is kept yet", "none kept"], room);
        return (Line::raw("none"), Line::raw(words));
    };
    let (sign, _, role) = outcome(&run.result);
    let took = fmt::took(run.whole_ms);
    let name = fitting(
        &[format!("{took}, {}", run_name(run)), took.clone()],
        room.saturating_sub(2),
    );
    let time = &cx.facts.time;
    let (ago, short) = (time.ago(run_ended(run)), time.ago_short(run_ended(run)));
    let place = cx.facts.names.worktree(&run.worktree);
    let when = fitting(&[format!("in {place}, {ago}"), ago, short], room);
    let value = vec![cx.theme.span(role, format!("{sign} ")), Span::raw(name)];
    (Line::from(value), Line::raw(when))
}

fn runs(cx: &Cx<'_>, _: &[()], sums: &Sums<'_>, room: usize) -> Told {
    let o = outcomes(sums.c, cx.scope.project(), cx.range().window());
    let others = others(&o);
    let Some(passed) = fmt::percent(o.passed, o.runs()) else {
        return (
            Line::raw("none"),
            Line::raw(fitting(
                &[others.join(", "), signs(&o, " "), signs(&o, "")],
                room,
            )),
        );
    };
    let value = fitting(
        &[
            format!("{}, {passed} passed", fmt::number(o.runs())),
            format!("{}, {passed} ok", fmt::number(o.runs())),
            format!("{passed} of {}", fmt::number(o.runs())),
            format!("{passed} ok"),
        ],
        room,
    );
    let context = match others.is_empty() {
        true => "none failed".into(),
        false => fitting(&[others.join(", "), signs(&o, " "), signs(&o, "")], room),
    };
    (Line::raw(value), Line::raw(context))
}

/// What the number and the share of the tile do not hold, the most telling first. The list shows
/// all of these runs, so the tile must not be silent about them.
fn others(o: &Outcomes) -> Vec<String> {
    [
        (o.failed, "failed"),
        (o.not_run, "not run"),
        (o.interrupted, "stopped"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, word)| format!("{} {word}", fmt::number(n)))
    .collect()
}

/// `✗ 41  ! 3  – 2`, or `✗41 !3 –2`: every other result by its sign, as Now's tile writes them and
/// the list and `?` explain, where their words do not fit.
fn signs(o: &Outcomes, apart: &str) -> String {
    let signs = [(o.failed, "✗"), (o.not_run, "!"), (o.interrupted, "–")];
    let said: Vec<String> = signs
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, sign)| format!("{sign}{apart}{}", fmt::number(n)))
        .collect();
    said.join(if apart.is_empty() { " " } else { "  " })
}

/// The middle time of every command in the range, and what it was before. Without a mark,
/// because it also changes with what was run.
fn usual(cx: &Cx<'_>, _: &[()], sums: &Sums<'_>, room: usize) -> Told {
    let of = |window| spread_middle(&wholes(sums.c, cx.scope.project(), window));
    let (now, before) = (of(cx.range().window()), of(cx.range().before()));
    let Some(now) = now else {
        let why = format!("needs {ENOUGH} runs");
        return (Line::raw("—"), Line::raw(why));
    };
    let context = match before.map(fmt::took) {
        Some(was) => fitting(&[format!("was {was} before"), format!("was {was}")], room),
        None => fitting(
            &["nothing to compare", "no days before", "none before"],
            room,
        ),
    };
    (Line::raw(fmt::took(now)), Line::raw(context))
}

fn written(cx: &Cx<'_>, _: &[()], Sums { days, .. }: &Sums<'_>, room: usize) -> Told {
    if days.runs == 0 {
        let words = fitting(&["no check ran", "none ran"], room);
        return (Line::raw("none"), Line::raw(words));
    }
    say::sum(cx.theme, &days.written, fmt::disk, room, || {
        let runs = fmt::count(days.runs, "check run", "check runs");
        fitting(&[format!("by {runs}"), "by the checks".into()], room)
    })
}

fn saved(_: &Cx<'_>, _: &[()], Sums { days, .. }: &Sums<'_>, room: usize) -> Told {
    let sum = &days.saved_ms;
    let value = match () {
        () if days.reused == 0 => {
            let words = fitting(&["nothing reused", "none reused"], room);
            return (Line::raw("none"), Line::raw(words));
        }
        () if sum.unknown() => UNKNOWN.to_owned(),
        () if sum.exact() => fmt::took(sum.known),
        () => format!("at least {}", fmt::took(sum.known)),
    };
    let passes = fmt::count(days.reused, "pass", "passes");
    (Line::raw(value), Line::raw(format!("from {passes}")))
}
