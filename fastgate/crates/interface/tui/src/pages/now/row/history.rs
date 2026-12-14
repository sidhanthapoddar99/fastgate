//! The last runs of what is selected, one small bar each, where the detail has rows to spare: how
//! long each took against the usual time, in the colour of how it ended.

use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::{outcome, run_name};
use crate::theme::Role;
use crate::widgets::ends;
use fastgate_status::CommandRun;
use ratatui::text::{Line, Span};

/// Fewer than this many rows say nothing that the other lines do not.
const LEAST: usize = 4;
/// More would be the Runs page.
const MOST: usize = 10;
/// The time of a run: `Fri 14:24`, or `2 Dec` when older.
const WHEN: usize = 9;
/// Its whole time at the right: `2m 52s`.
const TOOK: usize = 7;

/// What one kept run says of the selected one: its time and its result word.
pub(in crate::pages::now) type Of<'a> = &'a dyn Fn(&CommandRun) -> Option<(u64, &'static str)>;

/// The runs of a target, by the target's own time in each.
pub(in crate::pages::now) fn target<'a>(
    project: &'a str,
    name: &'a str,
) -> impl Fn(&CommandRun) -> Option<(u64, &'static str)> + 'a {
    move |run| {
        let cost = run.targets.iter().find(|t| t.target == name)?;
        let started = cost.status != "not_run" || cost.wall_ms > 0;
        (run.project == project && started).then_some((cost.wall_ms, outcome_word(&cost.status)))
    }
}

/// The runs of the same command, by their whole time.
pub(in crate::pages::now) fn command(
    like: &CommandRun,
) -> impl Fn(&CommandRun) -> Option<(u64, &'static str)> + '_ {
    move |run| {
        let same = run.project == like.project && run_name(run) == run_name(like);
        same.then(|| (run.whole_ms, outcome_word(&run.result)))
    }
}

fn outcome_word(result: &str) -> &'static str {
    match result {
        "passed" => "passed",
        "failed" => "failed",
        "not_run" => "not_run",
        _ => "interrupted",
    }
}

/// A blank line, a head and a bar for each of the newest runs that `of` names, in at most `rows`.
/// Nothing when fewer than two such runs are kept or the rows are too few.
pub(in crate::pages::now) fn lines(
    cx: &Cx<'_>,
    name: &str,
    of: Of<'_>,
    width: u16,
    rows: usize,
) -> Vec<Line<'static>> {
    if rows < LEAST {
        return Vec::new();
    }
    let runs: Vec<(&CommandRun, u64, &'static str)> = cx
        .runs()
        .iter()
        .filter_map(|run| of(run).map(|(ms, status)| (run, ms, status)))
        .take((rows - 2).min(MOST))
        .collect();
    if runs.len() < 2 {
        return Vec::new();
    }
    let t = cx.theme;
    let usual = usual(&runs);
    let most = runs
        .iter()
        .map(|r| r.1)
        .chain(usual)
        .max()
        .unwrap_or(1)
        .max(1);
    let note = usual.map_or_else(String::new, |ms| format!("│ usual {}", fmt::took(ms)));
    let head = ends(
        Line::from(Span::styled(format!("Last runs of {name}"), t.bold())),
        Line::from(t.span(Role::Dim, note)),
        width,
    );
    let cells = usize::from(width).saturating_sub(WHEN + 2 + 2 + TOOK + 1);
    let mut lines = vec![Line::default(), head];
    for (run, ms, status) in runs {
        lines.push(bar_line(cx, (run, ms, status), (usual, most), cells));
    }
    lines
}

/// The middle time of the runs that passed. `None` with fewer than three.
fn usual(runs: &[(&CommandRun, u64, &str)]) -> Option<u64> {
    let mut passed: Vec<u64> = runs
        .iter()
        .filter(|r| r.2 == "passed")
        .map(|r| r.1)
        .collect();
    if passed.len() < 3 {
        return None;
    }
    passed.sort_unstable();
    Some(passed[passed.len() / 2])
}

fn bar_line(
    cx: &Cx<'_>,
    (run, ms, status): (&CommandRun, u64, &str),
    (usual, most): (Option<u64>, u64),
    cells: usize,
) -> Line<'static> {
    let t = cx.theme;
    let (sign, _, role) = outcome(status);
    let filled = |ms: u64| ((ms as f64 / most as f64) * cells as f64).round() as usize;
    let length = filled(ms).clamp(1, cells.max(1));
    let mark = usual.map(filled).filter(|at| *at < cells);
    let mut bar = Vec::new();
    for at in 0..cells {
        let span = match (at < length, mark == Some(at)) {
            (_, true) => t.span(Role::Text, "│"),
            (true, false) => t.span(role, "━"),
            (false, false) => Span::styled("─", t.track()),
        };
        bar.push(span);
    }
    let when = cx.facts.time.when(run.started_ms);
    let mut line = Line::from(vec![
        t.span(Role::Dim, format!("{when:<WHEN$}")),
        Span::raw(" "),
        t.span(role, sign),
        Span::raw(" "),
    ]);
    line.spans.extend(bar);
    line.push_span(Span::raw(format!(" {:>TOOK$}", fmt::took(ms))));
    line
}
