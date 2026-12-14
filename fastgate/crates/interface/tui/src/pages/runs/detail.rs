//! What the list cannot say of the selected run: why it failed, how its time compares with the
//! usual one, and the command that does it again.

use super::row::Row;
use super::row::Set;
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::silent;
use crate::pages::opened::{fault, words};
use crate::pages::{Copied, Detail, Room};
use crate::say;
use crate::theme::Role;
use crate::theme::Theme;
use crate::widgets::{ends, label, wrapped};
use fastgate_status::CommandRun;
use ratatui::text::{Line, Span};

/// The column of the names in front of the facts.
pub(super) const NAME: u16 = 13;

pub(super) fn detail(cx: &Cx<'_>, row: &Row, run: &CommandRun, room: Room) -> Detail {
    let t = cx.theme;
    let time = say::usual::against(run, row.usual_ms);
    let (time, role) = match say::usual::marked(run, row.usual_ms) {
        true => (format!("▲ {time}"), Role::Warn),
        false => (time, Role::Text),
    };
    // Why a stopped run has nothing to be held against says nothing of it.
    let timed = run.result != "interrupted" || row.usual_ms.is_some();
    let beside = match super::row::set(cx, false) {
        Set::Few => super::row::told_beside(cx, row, run, room.width),
        Set::Small => super::row::told_reused(cx, run),
        Set::Full | Set::Wide => Vec::new(),
    };
    let mut lines = why(cx, run, room.width);
    if timed {
        lines.extend(under(
            t,
            ("Time", NAME),
            wrapped(t, role, &time, room.width - NAME),
        ));
    }
    let again = Copied::run(run, None).line(cx, ("Run it again", NAME), room.width);
    // The list's bars have their signs here, last, so they give way first.
    let signs = match super::row::set(cx, false) {
        Set::Few => Vec::new(),
        _ if run.parts.read().is_none() => Vec::new(),
        _ => {
            let legend = super::row::legend(cx, room.width.saturating_sub(NAME));
            legend
                .into_iter()
                .enumerate()
                .map(|(at, l)| label(t, if at == 0 { "Bars" } else { "" }, NAME, l.spans))
                .collect()
        }
    };
    let lines = lines.into_iter().chain(beside).chain([again]).chain(signs);
    Detail {
        title: Line::raw(words::title(cx, run)),
        right: result(cx, run),
        lines: lines.take(usize::from(room.rows)).collect(),
    }
}

/// What broke, or after how long it was stopped. Nothing for a run that passed.
fn result(cx: &Cx<'_>, run: &CommandRun) -> Line<'static> {
    let (role, text) = match fault::broke(run) {
        Some(broke) if run.result == "not_run" => (Role::Warn, format!("! {broke}")),
        Some(broke) => (Role::Bad, format!("✗ {broke}")),
        None if run.result == "interrupted" => (
            Role::Dim,
            format!("– stopped after {}", fmt::took(run.whole_ms)),
        ),
        _ => return Line::default(),
    };
    Line::from(cx.theme.span(role, text))
}

/// The first line beside its name, the others under it.
fn under(t: &Theme, (name, names): (&str, u16), lines: Vec<Line<'static>>) -> Vec<Line<'static>> {
    let named = lines.into_iter().enumerate().map(|(at, line)| {
        let name = if at == 0 { name } else { "" };
        label(t, name, names, line.spans)
    });
    named.collect()
}

/// What broke first and where, or what is not known of a run that was stopped too early. Words
/// that do not fit one line go on under it, so none is cut.
fn why(cx: &Cx<'_>, run: &CommandRun, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let cells = width.saturating_sub(NAME);
    if let Some(silent) = silent(run) {
        let said = words::stopped(run, silent);
        let missing = words::missing(run, silent);
        let text = missing.map_or_else(|| said.clone(), |what| format!("{said}, so {what}"));
        return under(
            t,
            ("Why", NAME),
            wrapped(t, Role::Text, &format!("{text}."), cells),
        );
    }
    let Some(first) = fault::first_failure(run) else {
        return Vec::new();
    };
    let place = first.location.as_deref().map(say::cause::place);
    // What never ran has no line of code that failed.
    let none = match first.status.as_str() {
        "not_run" => "",
        _ => "no file or line was kept",
    };
    let place = place.unwrap_or(none);
    let cause = say::cause::of(first);
    // Both on one line where they fit, with a space of two between them.
    if fmt::cells(&cause) + fmt::cells(place) + 2 <= usize::from(cells) {
        let cause = label(t, "Why", NAME, vec![Span::raw(cause)]);
        let place = Line::from(Span::styled(place.to_owned(), t.bold()));
        return vec![ends(cause, place, width)];
    }
    let mut lines = under(t, ("Why", NAME), wrapped(t, Role::Text, &cause, cells));
    let place = Span::styled(say::tail(place, usize::from(cells)), t.bold());
    lines.push(label(t, "", NAME, vec![place]));
    lines
}
