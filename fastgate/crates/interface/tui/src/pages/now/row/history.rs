//! The last runs of what is selected, one small bar each, where the detail has rows to spare: how
//! long each took against the usual time, in the colour of how it ended.

use super::wait::NAME;
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::{outcome, run_name};
use crate::pages::said::{Said, Tip};
use crate::theme::Role;
use crate::widgets::details::heading;
use crate::widgets::{bar, label};
use fastgate_status::CommandRun;
use ratatui::text::{Line, Span};

/// Fewer than this many rows say nothing that the other lines do not.
const LEAST: usize = 5;
/// More would be the Runs page.
const MOST: usize = 10;
/// The time of a run: `Fri 14:24`, or `2 Dec` when older.
const WHEN: usize = 9;
/// Its whole time at the right: `2m 52s`.
const TOOK: usize = 7;

/// What one kept run says of the selected one: its time and its result word.
pub(in crate::pages::now) type Of<'a> = &'a dyn Fn(&CommandRun) -> Option<(u64, &str)>;

/// The runs of a target under the same filter, or its full ones, by the target's own time in each.
/// A few cases say nothing of the whole target, nor it of them.
pub(in crate::pages::now) fn target<'a>(
    (project, filter): (&'a str, Option<&'a str>),
    name: &'a str,
) -> impl Fn(&CommandRun) -> Option<(u64, &str)> + 'a {
    move |run| {
        let cost = run.targets.iter().find(|t| t.target == name)?;
        let started = cost.status != fastgate_status::outcome::NOT_RUN || cost.wall_ms > 0;
        let same = run.project == project && run.filter.as_deref() == filter;
        (same && started).then_some((cost.wall_ms, cost.status.as_str()))
    }
}

/// The runs of the same targets under the same filter, reused ones counted too, by their whole
/// time. `names` in order.
pub(in crate::pages::now) fn same<'a>(
    (project, filter): (&'a str, Option<&'a str>),
    names: &'a [&'a str],
) -> impl Fn(&CommandRun) -> Option<(u64, &str)> + 'a {
    move |run| {
        let ran = run.targets.iter().map(|t| t.target.as_str());
        let reused = run.reused.iter().map(|t| t.target.as_str());
        let mut theirs: Vec<&str> = ran.chain(reused).collect();
        theirs.sort_unstable();
        let same = run.project == project && run.filter.as_deref() == filter;
        (same && theirs == names).then_some((run.whole_ms, run.result.as_str()))
    }
}

/// The runs of the same command under the same filter, by their whole time.
pub(in crate::pages::now) fn command(
    like: &CommandRun,
) -> impl Fn(&CommandRun) -> Option<(u64, &str)> + '_ {
    move |run| {
        let same = (&run.project, &run.filter) == (&like.project, &like.filter)
            && run_name(run) == run_name(like);
        same.then_some((run.whole_ms, run.result.as_str()))
    }
}

/// A blank line, a heading, the usual time and a bar for each of the newest runs that `of` names, in at most `rows`.
/// Nothing when fewer than two such runs are kept or the rows are too few.
pub(in crate::pages::now) fn lines(
    cx: &Cx<'_>,
    name: &str,
    of: Of<'_>,
    width: u16,
    rows: usize,
) -> Said {
    let mut said = Said::default();
    if rows < LEAST {
        return said;
    }
    let runs: Vec<(&CommandRun, u64, &str)> = cx
        .runs()
        .iter()
        .filter_map(|run| of(run).map(|(ms, status)| (run, ms, status)))
        .take((rows - 3).min(MOST))
        .collect();
    if runs.len() < 2 {
        return said;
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
    let head = heading(t, &format!("Last runs of {name}"), width);
    let cells = usize::from(width).saturating_sub(WHEN + 2 + 2 + TOOK + 1);
    said.add([Line::default(), head]);
    if let Some(ms) = usual {
        let value = vec![Span::raw(fmt::took(ms)), t.span(Role::Dim, ", at the │")];
        said.add([label(t, "Usual", NAME, value)]);
    }
    for (run, ms, status) in runs {
        let line = bar_line(cx, (run, ms, status), (usual, most), cells);
        said.told(line, tip(cx, (run, ms, status), usual));
    }
    said
}

fn tip(cx: &Cx<'_>, (run, ms, status): (&CommandRun, u64, &str), usual: Option<u64>) -> Tip {
    let (sign, word, _) = outcome(status);
    let moment = crate::say::moment(&cx.facts.time, run.started_ms);
    let against = usual.map(|usual| match ms >= usual {
        true => format!("{}, {} more", fmt::took(usual), fmt::took(ms - usual)),
        false => format!("{}, {} less", fmt::took(usual), fmt::took(usual - ms)),
    });
    Tip::new(format!("{sign} {word}, {moment}"))
        .fact("Took", fmt::took(ms))
        .maybe("Usually", against)
        .fact("Worktree", cx.facts.names.worktree(&run.worktree))
        .maybe(
            "Commit",
            run.commit.as_deref().map(|c| crate::fmt::fit(c, 12)),
        )
}

/// The middle time of the runs that passed. `None` with fewer than three.
fn usual(runs: &[(&CommandRun, u64, &str)]) -> Option<u64> {
    let mut passed: Vec<u64> = runs
        .iter()
        .filter(|r| r.2 == fastgate_status::outcome::PASSED)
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
    let bar = bar::marked(t, role, (ms.max(1), usual), most, cells);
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

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_status::{Part, outcome};

    /// A target's word reaches its bar as the store wrote it, so one that found no tests is not
    /// drawn as stopped.
    #[test]
    fn a_targets_word_reaches_its_bar_as_written() {
        let Some(Part::Read(commands)) = crate::testing::story().commands else {
            panic!("the story keeps its commands");
        };
        let mut run = commands.runs[0].clone();
        run.targets[0].status = outcome::NO_TESTS.into();
        let name = run.targets[0].target.clone();
        let of = target((&run.project, None), &name);
        assert_eq!(of(&run).map(|(_, word)| word), Some(outcome::NO_TESTS));
    }
}
