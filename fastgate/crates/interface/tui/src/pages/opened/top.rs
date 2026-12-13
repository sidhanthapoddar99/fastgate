//! The first lines of an opened run: which run it is, and for one that failed how much failed,
//! where, and why.

use super::{fault, words};
use crate::app::opened::{Opened, What};
use crate::cx::Cx;
use crate::fmt;
use crate::model::causes;
use crate::model::runs::{Silent, outcome, silent};
use crate::say;
use crate::theme::Role;
use crate::widgets::{cut, ends};
use fastgate_status::{CauseState, CommandFailure, CommandRun, FailureCause};
use ratatui::text::{Line, Span};

/// `Runs › studio gate in slot-3, Fri 16:48`, and how it ended at the right edge.
pub(super) fn title(cx: &Cx<'_>, opened: &Opened, width: u16) -> Line<'static> {
    let t = cx.theme;
    let (more, result) = match &opened.what {
        What::Run(run) => of_run(cx, run, width),
        What::Cause(cause) => of_cause(cx, cause),
    };
    let mut line = Line::from(vec![
        t.span(Role::Dim, format!("{} › ", opened.from.title())),
        Span::styled(name(cx, &opened.what), t.bold()),
    ]);
    line.push_span(t.span(Role::Dim, more));
    ends(line, Line::from(result), width)
}

/// Its name alone.
pub(super) fn name(cx: &Cx<'_>, what: &What) -> String {
    match what {
        What::Run(run) => words::title(cx, run),
        What::Cause(cause) => {
            let project = cx.facts.names.project(&cause.project);
            format!("{project} {}", cause.target)
        }
    }
}

fn of_run(cx: &Cx<'_>, run: &CommandRun, width: u16) -> (String, Span<'static>) {
    let mut more = String::new();
    if let Some(commit) = run.commit.as_deref().filter(|_| width >= 98) {
        more = format!(", commit {}", say::commit(commit));
    }
    if let Some(filter) = &run.filter {
        more.push_str(&format!(", only tests with {filter}"));
    }
    let (sign, word, role) = outcome(&run.result);
    let after = if run.result == "interrupted" {
        "after"
    } else {
        "in"
    };
    let took = match run.whole_ms {
        Some(ms) => format!(" {after} {}", fmt::took(ms)),
        None => ", time unknown".into(),
    };
    (more, cx.theme.span(role, format!("{sign} {word}{took}")))
}

fn of_cause(cx: &Cx<'_>, cause: &FailureCause) -> (String, Span<'static>) {
    let (sign, _, role) = causes::state(cause.now);
    let word = match cause.now {
        CauseState::Failing => "failing now",
        CauseState::NotRun => "cannot run now",
        CauseState::Sometimes => "fails sometimes",
        CauseState::Passes => "passes now",
        CauseState::Gone => "its worktrees are gone",
    };
    let result = cx.theme.span(role, format!("{sign} {word}"));
    (", its run is no longer listed".into(), result)
}

/// How long it ran until someone stopped it, then what is not known of it and why.
fn stopped(cx: &Cx<'_>, run: &CommandRun, silent: Silent) -> Vec<Line<'static>> {
    let t = cx.theme;
    let said = format!("– {}", words::stopped(run, silent));
    let mut lines = vec![Line::from(Span::styled(said, t.bold()))];
    let missing = words::missing(run, silent);
    lines.extend(missing.map(|what| Line::raw(format!("  It was stopped, so {what}."))));
    lines
}

/// How much failed and the first place, then why and in which test. Nothing for a run that
/// passed.
pub(super) fn failed(cx: &Cx<'_>, run: &CommandRun, width: u16) -> Vec<Line<'static>> {
    if let Some(silent) = silent(run) {
        return stopped(cx, run, silent);
    }
    let Some(broke) = fault::broke(run) else {
        return Vec::new();
    };
    match fault::first_failure(run) {
        Some(first) => {
            let alone = run.failures.len() == 1 && fault::tests_failed(run).0 < 2;
            of_failure(cx, &broke, first, alone, width)
        }
        None => {
            let t = cx.theme;
            let (sign, _, role) = outcome(&run.result);
            let role = t.style(role).patch(strong());
            let why = match run.result.as_str() {
                "not_run" => "  Why it could not run was not kept.",
                _ => "  No cause and no file was kept for it.",
            };
            vec![
                Line::from(Span::styled(format!("{sign} {broke}"), role)),
                Line::from(t.span(Role::Dim, why)),
            ]
        }
    }
}

fn strong() -> ratatui::style::Style {
    ratatui::style::Style::new().add_modifier(ratatui::style::Modifier::BOLD)
}

/// The two lines of one failure, after the words that say how much failed.
pub(super) fn of_failure(
    cx: &Cx<'_>,
    broke: &str,
    first: &CommandFailure,
    alone: bool,
    width: u16,
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let (sign, role) = match first.status.as_str() {
        "not_run" => ("!", Role::Warn),
        _ => ("✗", Role::Bad),
    };
    let mut head = Line::from(Span::styled(
        format!("{sign} {broke}"),
        t.style(role).patch(strong()),
    ));
    match first.location.as_deref().map(say::cause::place) {
        Some(place) => {
            head.push_span(t.span(Role::Dim, if alone { " at " } else { ", first at " }));
            let room = usize::from(width).saturating_sub(head.width());
            head.push_span(Span::styled(say::tail(place, room), t.bold()));
        }
        // What never ran has no line of code that failed.
        None if first.status == "not_run" => {}
        None if first.log.is_some() => {
            head.push_span(t.span(Role::Dim, ", its place may be in the log below"));
        }
        None => head.push_span(t.span(Role::Dim, ", no file and line were kept")),
    }
    let mut why = Line::raw(format!("  {}", say::cause::of(first)));
    if let Some(tests) = words::tests_of(first) {
        why.push_span(t.span(Role::Dim, format!("   in {tests}")));
    }
    vec![cut(head, width), cut(why, width)]
}

/// That the result is for other code than what is there now.
pub(super) fn edited(cx: &Cx<'_>, run: &CommandRun, width: u16) -> Option<Line<'static>> {
    let text = format!("! {}", run.edited.as_ref()?);
    Some(cut(Line::from(cx.theme.span(Role::Warn, text)), width))
}
