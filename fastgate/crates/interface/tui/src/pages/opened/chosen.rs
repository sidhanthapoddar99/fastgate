//! What failed in the selected target, and the command that does it again.

use super::fault;
use crate::app::opened::{Opened, What};
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::outcome;
use crate::pages::{Detail, Side};
use crate::say;
use crate::theme::{Role, Theme};
use crate::widgets::{ends, filled};
use fastgate_status::CommandFailure;
use ratatui::text::{Line, Span};

/// What the command is called that does the run or its failure again.
const AGAIN: &str = "Run it again";

/// The command that `c` copies now, under what failed: the failure in view again, else the whole
/// run.
pub(super) fn again(cx: &Cx<'_>, opened: &Opened, width: u16, short: bool) -> Vec<Line<'static>> {
    let rows = if short { 1 } else { crate::pages::Room::ALL };
    let room = crate::pages::Room { width, rows };
    opened.rerun().block_in(cx, AGAIN, room)
}

/// The same in a box of its own, for a run with nothing else to say there.
pub(super) fn again_alone(cx: &Cx<'_>, opened: &Opened, width: u16) -> Detail {
    opened.rerun().boxed(cx, AGAIN, width)
}

/// The failures of the selected target when there is more to say than the first one, which stands
/// at the top: how many there are, for the box's edge, and at most `most` of them, with the one
/// in view among them.
pub(super) fn causes(
    cx: &Cx<'_>,
    opened: &Opened,
    width: u16,
    most: usize,
) -> (Line<'static>, Vec<Line<'static>>) {
    let t = cx.theme;
    let failures = opened.failures();
    let told = |one: &CommandFailure| match &opened.what {
        What::Run(run) => fault::first_failure(run) == Some(one),
        What::Cause(_) => true,
    };
    if failures.len() < 2 && failures.iter().all(|one| told(one)) {
        return (Line::default(), Vec::new());
    }
    let at = opened.failure.unwrap_or(0).min(failures.len() - 1);
    let more_below = |top: usize| failures.len().saturating_sub(top + most);
    let mut room = most;
    let mut top = (at + 1).saturating_sub(room);
    if more_below(top) > 0 {
        // The last line says how many more there are.
        room -= 1;
        top = (at + 1).saturating_sub(room);
    }
    let name = opened
        .targets()
        .get(opened.target)
        .map_or("", |t| t.name)
        .to_owned();
    let count = fmt::count(failures.len() as u64, "cause", "causes");
    let note = Line::from(t.span(Role::Dim, format!("{count} of failure in {name}")));
    let shown = failures.iter().enumerate().skip(top).take(room);
    let mut lines: Vec<Line<'static>> = shown
        .map(|(n, failure)| cause(t, failure, n == at, width))
        .collect();
    let more = failures.len().saturating_sub(top + room);
    if more > 0 {
        let text = format!("  … {more} more below, f goes on");
        lines.push(Line::from(t.span(Role::Dim, text)));
    }
    (note, lines)
}

/// What went wrong, where, and in how many tests.
fn cause(t: &Theme, failure: &CommandFailure, here: bool, width: u16) -> Line<'static> {
    let mark = match here {
        true => t.span(Role::Accent, "▸ "),
        false => Span::raw("  "),
    };
    let place = failure.location.as_deref().map(say::cause::place);
    let tests = match &failure.case_id {
        Some(_) => fmt::count(1 + u64::from(failure.same_cause), "test", "tests"),
        None => String::new(),
    };
    // The end of a path says which file it is, so the cause is what gives way.
    let (sign, _, role) = outcome(&failure.status);
    let sign = t.span(role, format!("{sign} "));
    let none = match failure.status.as_str() {
        fastgate_status::outcome::NOT_RUN => "",
        _ => "no place kept",
    };
    let place = say::tail(place.unwrap_or(none), usize::from(width / 2));
    let left = Line::from(vec![mark, sign, Span::raw(say::cause::of(failure))]);
    let mut right = Line::from(t.span(Role::Dim, place));
    right.extend(filled(Line::raw(tests), 10, Side::Right).spans);
    ends(left, right, width)
}
