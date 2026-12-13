//! The key numbers: the last run, then the runs of the range as a whole. They come from the
//! totals of the days, because the list holds only the newest commands.

use crate::cx::{Cx, Width};
use crate::fmt::{self, UNKNOWN};
use crate::model::runs::{outcome, run_ended, run_name};
use crate::model::speed::{ENOUGH, middle};
use crate::model::totals::{Outcomes, Totals, days, outcomes, total, wholes};
use crate::pages::{self, Tell, Tile, Told};
use crate::say::{self, fitting};
use fastgate_status::Commands;
use ratatui::text::{Line, Span};

/// What the tiles are made of.
struct Sums<'a> {
    c: &'a Commands,
    days: Totals,
    /// The listed runs that no number here counts.
    older: u64,
}

pub(super) fn tiles(cx: &Cx<'_>, older: u64) -> Vec<Tile> {
    let of = |c| days(c, cx.scope.project.as_deref(), cx.scope.range.window());
    let sums = cx.commands().map(|c| Sums {
        c,
        days: total(of(c)),
        older,
    });
    let small = cx.width == Width::Compact;
    let width = |small_one: u16, wide: u16| if small { small_one } else { wide };
    // The first stands one column from the edge and the last ends one before it.
    let parts: [(&str, u16, Tell<(), Sums<'_>>); 5] = [
        ("Last run", width(22, 29), last),
        ("Runs", width(17, 24), runs),
        ("Usual whole time", width(18, 23), usual),
        ("Written to disk", width(22, 23), written),
        ("Tests not repeated", 20, saved),
    ];
    pages::tiles(cx, &[], &sums, &parts[..if small { 4 } else { 5 }])
}

/// The newest run of the project, whatever the range is.
fn last(cx: &Cx<'_>, _: &[()], sums: &Sums<'_>, room: usize) -> Told {
    let Some(run) = sums.c.runs.iter().find(|r| cx.shows(&r.project)) else {
        return (Line::raw("none"), Line::raw("no run is kept yet"));
    };
    let (sign, _, role) = outcome(&run.result);
    let took = run.whole_ms.map_or_else(|| UNKNOWN.into(), fmt::took);
    let (project, name) = (cx.facts.names.project(&run.project), run_name(run));
    let name = fitting(
        &[
            format!("{took}, {project} {name}"),
            format!("{took}, {name}"),
        ],
        room.saturating_sub(2),
    );
    let ago = cx.facts.time.ago(run_ended(run));
    let place = cx.facts.names.worktree(&run.worktree);
    let when = fitting(&[format!("in {place}, {ago}"), ago], room);
    let value = vec![cx.theme.span(role, format!("{sign} ")), Span::raw(name)];
    (Line::from(value), Line::raw(when))
}

fn runs(cx: &Cx<'_>, _: &[()], sums: &Sums<'_>, room: usize) -> Told {
    let o = outcomes(sums.c, cx.scope.project.as_deref(), cx.scope.range.window());
    let others = others(&o, sums.older);
    let Some(passed) = fmt::percent(o.passed, o.runs()) else {
        return (Line::raw("none"), Line::raw(some_of(&others, room)));
    };
    let value = fitting(
        &[
            format!("{}, {passed} passed", fmt::number(o.runs())),
            format!("{}, {passed} ok", fmt::number(o.runs())),
        ],
        room,
    );
    let context = match others.is_empty() {
        true => "none failed".into(),
        false => some_of(&others, room),
    };
    (Line::raw(value), Line::raw(context))
}

/// What the number and the share of the tile do not hold, the most telling first. The list shows
/// all of these runs, so the tile must not be silent about them.
fn others(o: &Outcomes, older: u64) -> Vec<String> {
    [
        (o.failed, "failed"),
        (older, "older"),
        (o.not_run, "not run"),
        (o.interrupted, "stopped"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, word)| format!("{} {word}", fmt::number(n)))
    .collect()
}

/// As many as fit, and `…` when that is not all.
fn some_of(said: &[String], room: usize) -> String {
    let texts: Vec<String> = (1..=said.len())
        .rev()
        .map(|n| {
            let more = if n < said.len() { " …" } else { "" };
            format!("{}{more}", said[..n].join(", "))
        })
        .collect();
    fitting(&texts, room)
}

/// The middle time of every command in the range, and what it was before. Without a mark,
/// because it also changes with what was run.
fn usual(cx: &Cx<'_>, _: &[()], sums: &Sums<'_>, room: usize) -> Told {
    let of = |window| middle(&wholes(sums.c, cx.scope.project.as_deref(), window));
    let (now, before) = (of(cx.scope.range.window()), of(cx.scope.range.before()));
    let Some(now) = now else {
        let why = format!("needs {ENOUGH} runs");
        return (Line::raw("—"), Line::raw(why));
    };
    let context = match before.map(fmt::took) {
        Some(was) => fitting(&[format!("was {was} before"), format!("was {was}")], room),
        None => fitting(&["nothing to compare", "no days before"], room),
    };
    (Line::raw(fmt::took(now)), Line::raw(context))
}

fn written(cx: &Cx<'_>, _: &[()], Sums { days, .. }: &Sums<'_>, room: usize) -> Told {
    if days.runs == 0 {
        return (Line::raw("none"), Line::raw("no target ran"));
    }
    say::sum(cx.theme, &days.written, fmt::disk, room, || {
        let runs = fmt::count(days.runs, "target run", "target runs");
        fitting(&[format!("by {runs}"), "by the targets".into()], room)
    })
}

fn saved(_: &Cx<'_>, _: &[()], Sums { days, .. }: &Sums<'_>, _: usize) -> Told {
    let sum = &days.saved_ms;
    let value = match () {
        () if days.reused == 0 => return (Line::raw("none"), Line::raw("nothing reused")),
        () if sum.unknown() => UNKNOWN.to_owned(),
        () if sum.exact() => fmt::took(sum.known),
        () => format!("at least {}", fmt::took(sum.known)),
    };
    let passes = fmt::count(days.reused, "pass", "passes");
    (Line::raw(value), Line::raw(format!("from {passes}")))
}
