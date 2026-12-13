//! What the list cannot say of the selected run: why it failed, how its time compares with the
//! usual one, and the command that does it again.

use super::row::Row;
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::silent;
use crate::pages::opened::{fault, words};
use crate::pages::{Copied, Detail, Room};
use crate::say;
use crate::theme::Role;
use crate::widgets::{ends, label};
use fastgate_status::CommandRun;
use ratatui::text::{Line, Span};

/// The column of the names in front of the facts.
const NAME: u16 = 13;

pub(super) fn detail(cx: &Cx<'_>, row: &Row, run: &CommandRun, room: Room) -> Detail {
    let t = cx.theme;
    let time = say::usual::against(run, row.usual_ms);
    let time = match say::usual::marked(run, row.usual_ms) {
        true => t.span(Role::Warn, format!("▲ {time}")),
        false => Span::raw(time),
    };
    // Why a stopped run has nothing to be held against says nothing of it.
    let timed = run.result != "interrupted" || row.usual_ms.is_some();
    let lines = [
        why(cx, run, room.width),
        timed.then(|| label(t, "Time", NAME, vec![time])),
        Some(Copied::run(run, None).line(cx, ("Run it again", NAME), room.width)),
    ];
    let lines = lines.into_iter().flatten();
    Detail {
        title: Line::raw(words::title(cx, run)),
        right: result(cx, run),
        lines: lines.take(usize::from(room.rows)).collect(),
    }
}

/// What broke, or after how long it was stopped. Nothing for a run that passed.
fn result(cx: &Cx<'_>, run: &CommandRun) -> Line<'static> {
    let (role, text) = match (fault::broke(run), run.whole_ms) {
        (Some(broke), _) if run.result == "not_run" => (Role::Warn, format!("! {broke}")),
        (Some(broke), _) => (Role::Bad, format!("✗ {broke}")),
        (None, Some(ms)) if run.result == "interrupted" => {
            (Role::Dim, format!("– stopped after {}", fmt::took(ms)))
        }
        _ => return Line::default(),
    };
    Line::from(cx.theme.span(role, text))
}

/// What broke first and where, or what is not known of a run that was stopped too early.
fn why(cx: &Cx<'_>, run: &CommandRun, width: u16) -> Option<Line<'static>> {
    if let Some(silent) = silent(run) {
        let said = words::stopped(run, silent);
        let missing = words::missing(run, silent);
        let text = missing.map_or_else(|| said.clone(), |what| format!("{said}, so {what}"));
        let cells = usize::from(width.saturating_sub(NAME + 1));
        let text = say::fitting(&[text, said], cells);
        return Some(label(
            cx.theme,
            "Why",
            NAME,
            vec![Span::raw(format!("{text}."))],
        ));
    }
    let first = fault::first_failure(run)?;
    let place = first.location.as_deref().map(say::cause::place);
    // What never ran has no line of code that failed.
    let none = match first.status.as_str() {
        "not_run" => "",
        _ => "no file or line was kept",
    };
    let place = say::tail(place.unwrap_or(none), usize::from(width / 2));
    let cause = label(
        cx.theme,
        "Why",
        NAME,
        vec![Span::raw(say::cause::of(first))],
    );
    let place = Line::from(Span::styled(place, cx.theme.bold()));
    Some(ends(cause, place, width))
}
