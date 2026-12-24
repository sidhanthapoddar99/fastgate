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
use crate::widgets::{cut, ends, wrapped};
use fastgate_status::{CauseState, CommandFailure, CommandRun, FailureCause};
use ratatui::text::{Line, Span};

/// `Runs › harbor gate in slot-3, Fri 16:48`, and how it ended at the right edge.
pub(super) fn title(cx: &Cx<'_>, opened: &Opened, width: u16) -> Line<'static> {
    let t = cx.theme;
    let (more, result) = match &opened.what {
        What::Run(run) => of_run(cx, run),
        What::Cause(cause) => of_cause(cx, cause),
    };
    let mut line = Line::from(vec![
        t.span(Role::Dim, format!("{} › ", opened.from.title())),
        Span::styled(name(cx, &opened.what), t.bold()),
    ]);
    // The commit where the whole line has room for it beside how the run ended; it is the first
    // fact to give way, so the name and the result are never cut for it.
    let commit = match &opened.what {
        What::Run(run) => run
            .commit
            .as_deref()
            .map(|c| format!(", commit {}", say::commit(c))),
        What::Cause(_) => None,
    };
    let taken = line.width() + fmt::cells(&more) + 2 + result.width();
    if let Some(commit) = commit.filter(|c| taken + fmt::cells(c) <= usize::from(width)) {
        line.push_span(t.span(Role::Dim, commit));
    }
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

fn of_run(cx: &Cx<'_>, run: &CommandRun) -> (String, Span<'static>) {
    let mut more = String::new();
    if let Some(filter) = &run.filter {
        more.push_str(&format!(", only tests with {filter}"));
    }
    let (sign, word, role) = outcome(&run.result);
    let after = if run.result == fastgate_status::outcome::INTERRUPTED {
        "after"
    } else {
        "in"
    };
    let took = fmt::took(run.whole_ms);
    (
        more,
        cx.theme.span(role, format!("{sign} {word} {after} {took}")),
    )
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
fn stopped(cx: &Cx<'_>, run: &CommandRun, silent: Silent, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let said = format!("– {}", words::stopped(run, silent));
    let mut lines = vec![Line::from(Span::styled(said, t.bold()))];
    if let Some(what) = words::missing(run, silent) {
        let text = format!("It was stopped, so {what} were not recorded.");
        lines.extend(hung(wrapped(
            t,
            Role::Text,
            &text,
            width.saturating_sub(HANG),
        )));
    }
    lines
}

/// The cells that the lines under the first one stand in from the edge.
const HANG: u16 = 2;

/// Lines that stand under the first one's words, after its sign.
fn hung(lines: Vec<Line<'static>>) -> Vec<Line<'static>> {
    let pad = " ".repeat(usize::from(HANG));
    lines
        .into_iter()
        .map(|mut line| {
            line.spans.insert(0, Span::raw(pad.clone()));
            line
        })
        .collect()
}

/// How much failed and the first place, then why and in which test. Nothing for a run that
/// passed.
pub(super) fn failed(cx: &Cx<'_>, run: &CommandRun, width: u16) -> Vec<Line<'static>> {
    if let Some(silent) = silent(run) {
        return stopped(cx, run, silent, width);
    }
    let Some(broke) = fault::broke(run) else {
        return Vec::new();
    };
    match fault::first_failure(run) {
        Some(first) => {
            let alone = run.failures.len() == 1 && fault::tests_failed(run).0 < 2;
            let script = fault::script(run, first);
            let mut lines = of_failure(cx, &broke, first, alone, width);
            if let Some(script) = script {
                // The first line has said that it failed, so only a reason is news.
                if !script.has_reason {
                    lines.truncate(1);
                }
                let needs = if script.targets.len() == 1 {
                    "needs"
                } else {
                    "need"
                };
                let who = format!("{} {needs} it.", say::list(&script.targets));
                let room = width.saturating_sub(HANG);
                lines.extend(hung(wrapped(cx.theme, Role::Dim, &who, room)));
            }
            lines
        }
        None => {
            let t = cx.theme;
            let (sign, _, role) = outcome(&run.result);
            let role = t.style(role).patch(strong());
            let why = format!("  {}", words::no_cause(run));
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
    let (sign, _, role) = outcome(&first.status);
    let mut head = Line::from(Span::styled(
        format!("{sign} {broke}"),
        t.style(role).patch(strong()),
    ));
    let mut lines = Vec::new();
    match first.location.as_deref().map(say::cause::place) {
        Some(place) => {
            let at = if alone { " at" } else { ", first at" };
            head.push_span(t.span(Role::Dim, at));
            // A place too long for the line stands whole under it, because a cut path names no file.
            let room = usize::from(width).saturating_sub(head.width() + 1);
            let place = Span::styled(place.to_owned(), t.bold());
            match fmt::cells(&place.content) <= room {
                true => {
                    head.push_span(Span::raw(" "));
                    head.push_span(place);
                }
                false => lines.push(Line::from(vec![Span::raw("  "), place])),
            }
        }
        // What never ran has no line of code that failed.
        None if first.status == fastgate_status::outcome::NOT_RUN => {}
        None if first.log.is_some() => {
            head.push_span(t.span(Role::Dim, ", its place may be in the log below"));
        }
        None => head.push_span(t.span(Role::Dim, ", no file and line were kept")),
    }
    let room = width.saturating_sub(HANG);
    let mut why = wrapped(t, Role::Text, &say::cause::of(first), room);
    if let Some(tests) = words::tests_of(first) {
        let tests = format!("in {tests}");
        match why.last_mut() {
            Some(last) if last.width() + 3 + fmt::cells(&tests) <= usize::from(room) => {
                last.push_span(t.span(Role::Dim, format!("   {tests}")));
            }
            _ => why.extend(wrapped(t, Role::Dim, &tests, room)),
        }
    }
    let mut all = vec![cut(head, width)];
    all.append(&mut lines);
    all.extend(hung(why));
    all
}

/// That the result is for other code than what is there now, wrapped under its sign.
pub(super) fn edited(cx: &Cx<'_>, run: &CommandRun, width: u16) -> Option<Vec<Line<'static>>> {
    let text = format!("! {}", run.edited.as_ref()?);
    let mut lines = wrapped(cx.theme, Role::Warn, &text, width.saturating_sub(HANG)).into_iter();
    let first = lines.next()?;
    let mut all = vec![first];
    all.extend(hung(lines.collect()));
    Some(all)
}
