//! What each target of a running run does now, and each unit of a gate's other rungs: its state, the
//! time so far and, where its last runs say it, the time it usually takes.

use super::{names_width, padded};
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::outcome;
use crate::pages::said::{Said, Tip};
use crate::theme::Role;
use crate::widgets::{bar, told, wrapped};
use fastgate_base::progress::{Late, State, Target};
use fastgate_status::outcome;
use ratatui::text::{Line, Span};

/// The order they are listed in: what needs a look, what goes on, what comes, what is over.
const ORDER: [State; 6] = [
    State::Failed,
    State::NotRun,
    State::Running,
    State::Building,
    State::Queued,
    State::Passed,
];

/// How many targets do what, and a line for each at `now_ms`. `column`: the cells of the names of
/// the facts.
pub(super) fn listed(
    cx: &Cx<'_>,
    targets: &[Target],
    now_ms: u64,
    (width, column): (u16, u16),
) -> Said {
    let mut said = Said::default();
    for (name, of_rungs) in [("Targets", false), ("Checks", true)] {
        let of = || targets.iter().filter(|t| t.rung.is_some() == of_rungs);
        if of().next().is_some() || (targets.is_empty() && !of_rungs) {
            let all = format!("{}: {}", of().count(), counts(of));
            said.add(told(cx.theme, name, &all, width, column));
        }
    }
    let labels: Vec<String> = targets.iter().map(Target::label).collect();
    let names = names_width(labels.iter().map(String::as_str), width);
    let says: Vec<String> = targets.iter().map(|t| says(t, now_ms)).collect();
    let words = says.iter().map(|s| fmt::cells(s)).max().unwrap_or(0);
    let cells = usize::from(width).saturating_sub(names + words + 4);
    // One scale for all of them, so the longest bar is the one that the run waits for.
    let most = targets
        .iter()
        .map(|t| spent(t, now_ms).max(t.usual_ms.unwrap_or(0)));
    let most = most.max().unwrap_or(0).max(1);
    let mut rows: Vec<(&Target, String)> = targets.iter().zip(says).collect();
    rows.sort_by_key(|(t, _)| (place(t.state), reused(t)));
    for (target, says) in rows {
        let t = cx.theme;
        let (sign, role) = sign(target.state);
        let mut line = Line::from(vec![
            t.span(role, sign),
            Span::raw(" "),
            Span::raw(padded(&target.label(), names)),
            Span::raw(" "),
        ]);
        let measured = (spent(target, now_ms), target.usual_ms);
        line.spans.extend(match reused(target) {
            true => vec![Span::raw(" ".repeat(cells))],
            false => bar::marked(t, role, measured, most, cells),
        });
        line.push_span(t.span(Role::Dim, format!(" {says:>words$}")));
        said.told(line, tip(target, now_ms));
        for line in late(cx, target, now_ms, width) {
            said.told(line, tip(target, now_ms));
        }
    }
    said
}

/// Under a target, what of it has gone on far over its usual time: its tests that have longest, or
/// the target itself.
fn late(cx: &Cx<'_>, target: &Target, now_ms: u64, width: u16) -> Vec<Line<'static>> {
    const TESTS: usize = 3;
    const SIGN: &str = "  ! ";
    let said = |late: &Late| match (&late.test, late.not_back) {
        (Some(test), _) => format!("{test}: {}", late.time(now_ms, fmt::took)),
        (None, None | Some(0)) => "far over its usual time".to_owned(),
        (None, Some(n)) => {
            let tests = fmt::count(n, "test is", "tests are");
            format!("far over its usual time, and {tests} not back")
        }
    };
    let more = target.late.len().saturating_sub(TESTS);
    let more = (more > 0).then(|| format!("{more} more far over their usual time"));
    let said = target.late.iter().take(TESTS).map(said).chain(more);
    let indent = fmt::cells(SIGN);
    let room = width.saturating_sub(indent as u16);
    let lines = said.flat_map(|text| {
        let lines = wrapped(cx.theme, Role::Warn, &text, room);
        lines.into_iter().enumerate().map(|(row, mut line)| {
            let sign = if row == 0 { SIGN } else { "    " };
            line.spans.insert(0, cx.theme.span(Role::Warn, sign));
            line
        })
    });
    lines.collect()
}

/// How long it has gone on, or took.
fn spent(target: &Target, now_ms: u64) -> u64 {
    let started = target.started_ms;
    started.map_or(0, |at| target.ended_ms.unwrap_or(now_ms).saturating_sub(at))
}

/// It ended and never started, so an earlier pass answered for it.
fn reused(target: &Target) -> bool {
    target.state == State::Passed && target.started_ms.is_none()
}

fn place(state: State) -> usize {
    ORDER
        .iter()
        .position(|s| *s == state)
        .unwrap_or(ORDER.len())
}

fn sign(state: State) -> (&'static str, Role) {
    let ended = |word| {
        let (sign, _, role) = outcome(word);
        (sign, role)
    };
    match state {
        State::Failed => ended(outcome::FAILED),
        State::NotRun => ended(outcome::NOT_RUN),
        State::Running => ("▶", Role::Info),
        State::Building => ("▷", Role::Info),
        State::Queued => ("·", Role::Dim),
        State::Passed => ended(outcome::PASSED),
    }
}

/// `3 running, 2 queued, 6 passed`.
fn counts<'t, T: Iterator<Item = &'t Target>>(targets: impl Fn() -> T) -> String {
    let some = ORDER.iter().filter_map(|state| {
        let n = targets().filter(|t| t.state == *state).count();
        (n > 0).then(|| format!("{n} {}", state.name()))
    });
    some.collect::<Vec<_>>().join(", ")
}

/// The state and its time: `building 12s of ~40s`, `passed in 8s`, `queued, ~40s`.
fn says(target: &Target, now_ms: u64) -> String {
    let word = target.state.name();
    // Parts of a second only flicker while it goes on.
    let spent = fmt::took(match target.state.ended() {
        true => spent(target, now_ms),
        false => whole_seconds(spent(target, now_ms)),
    });
    let usual = target
        .usual_ms
        .map(|ms| format!("~{}", fmt::took(whole_seconds(ms))));
    match (target.state, usual) {
        _ if reused(target) => "reused".to_owned(),
        (State::Queued, Some(usual)) => format!("{word}, {usual}"),
        (State::Queued, None) => word.to_owned(),
        (State::Building | State::Running, Some(usual)) => format!("{word} {spent} of {usual}"),
        (State::Building | State::Running, None) => format!("{word} {spent}"),
        (State::NotRun, _) if target.started_ms.is_none() => word.to_owned(),
        _ => format!("{word} in {spent}"),
    }
}

fn whole_seconds(ms: u64) -> u64 {
    if ms < 1000 { ms } else { ms / 1000 * 1000 }
}

/// All that is known of a target at this moment.
pub(crate) fn tip(target: &Target, now_ms: u64) -> Tip {
    let of_rung = target.rung.is_some();
    let means = match target.state {
        _ if reused(target) => "Nothing it reads has changed since it last passed.",
        State::Queued if of_rung => "It starts when one before it has ended.",
        State::Building | State::Running if of_rung => "The gate runs it.",
        State::Passed if of_rung => "It passed.",
        State::Failed if of_rung => "It failed. The gate says more when it ends.",
        State::Queued => "It starts when the run has room for it.",
        State::Building => "It builds, or its first test has not ended yet.",
        State::Running => "Its tests run.",
        State::Passed => "Every test passed.",
        State::Failed => "A test failed. The run says more when it ends.",
        State::NotRun => "It could not run, or an earlier failure stopped it.",
    };
    let word = if reused(target) {
        "reused"
    } else {
        target.state.name()
    };
    let time = target.started_ms.map(|_| fmt::took(spent(target, now_ms)));
    let time_name = if target.ended_ms.is_some() {
        "Took"
    } else {
        "So far"
    };
    let last = match target.filter {
        Some(_) => "the last run with the same filter",
        None => "its last full run",
    };
    let tests = target
        .tests
        .map(|n| format!("{} in {last}", fmt::number(n)));
    Tip::new(format!(
        "{} {} {word}",
        sign(target.state).0,
        target.label()
    ))
    .fact("Now", means)
    .maybe(time_name, time)
    .maybe("Usually", target.usual_ms.map(fmt::took))
    .maybe("Tests", tests)
}
