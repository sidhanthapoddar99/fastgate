//! The cells of a row: what it saves with its bar, where it is, and how sure that is.

use super::Improve;
use super::rules::{self, Evidence, State, Suggestion};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::Side;
use crate::theme::Role;
use crate::widgets::bar::bar;
use crate::widgets::details::shown_by;
use crate::widgets::{dash, dotted, filled, label, told};
use fastgate_status::Tracked;
use ratatui::text::{Line, Span};

/// A number, and a bar on the scale of the largest one in its column.
fn measured(
    cx: &Cx<'_>,
    text: String,
    part: Option<(u64, u64)>,
    (number, width): (u16, u16),
) -> Line<'static> {
    let mut line = filled(Line::raw(text), number.min(width), Side::Right);
    let room = width.saturating_sub(number + 1);
    if let Some((value, top)) = part.filter(|(_, top)| room > 0 && *top > 0) {
        line.push_span(Span::raw(" "));
        line.spans
            .extend(bar(cx.theme, Some(value as f64 / top as f64), room));
    }
    line
}

impl Improve {
    fn top(&self, of: impl Fn(&Suggestion) -> Option<u64>) -> u64 {
        self.rows.iter().filter_map(of).max().unwrap_or(0)
    }

    pub(super) fn time(&self, cx: &Cx<'_>, s: &Suggestion, width: u16) -> Line<'static> {
        let Some(ms) = s.saves.time else {
            return filled(Line::from(dash(cx.theme)), width.min(10), Side::Right);
        };
        let top = self.top(|s| s.saves.time);
        let text = format!("~{}", rules::about(ms));
        measured(cx, text, Some((ms, top)), (10, width))
    }

    pub(super) fn written(&self, cx: &Cx<'_>, s: &Suggestion, width: u16) -> Line<'static> {
        match (s.saves.bytes, s.saves.once) {
            (Some(bytes), _) => {
                let text = format!("~{}", fmt::disk(rules::about_bytes(bytes)));
                let top = self.top(|s| s.saves.bytes);
                measured(cx, text, Some((bytes, top)), (10, width))
            }
            // Saved one time, so it has no place on the scale of a day.
            (None, Some(once)) => {
                let text = format!("{} once", fmt::disk(once));
                measured(cx, text, None, (10, width))
            }
            (None, None) => filled(Line::from(dash(cx.theme)), width.min(10), Side::Right),
        }
    }
}

/// The facts of a suggestion in the detail: what it saves or why nothing says, how sure that is,
/// how often it was seen, and its status with the key that moves it.
pub(super) fn facts(cx: &Cx<'_>, s: &Suggestion, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let names = super::detail::NAMES;
    let time = s
        .saves
        .time
        .map(|ms| format!("~{} a day", rules::about(ms)));
    let disk = match (s.saves.bytes, s.saves.once) {
        (Some(bytes), _) => Some(format!("~{} a day", fmt::disk(rules::about_bytes(bytes)))),
        (None, Some(once)) => Some(format!("{} once", fmt::disk(once))),
        (None, None) => None,
    };
    let saves: Vec<String> = time.into_iter().chain(disk).collect();
    let mut lines = match (saves.is_empty(), s.unknown) {
        (false, _) => vec![label(t, "Saves", names, vec![Span::raw(saves.join(", "))])],
        (true, why) => {
            let why = why.unwrap_or("Nothing measured says how much.");
            let text = format!("{}. {why}", fmt::UNKNOWN);
            let said = crate::widgets::wrapped(t, Role::Dim, &text, width.saturating_sub(names));
            crate::widgets::under(t, ("Saves", names), said)
        }
    };
    lines.push(label(t, "Evidence", names, evidence(cx, s.evidence).spans));
    if let Some(seen) = &s.seen {
        lines.push(label(t, "Seen", names, vec![Span::raw(seen.clone())]));
    }
    if let Some(followed) = &s.followed {
        lines.extend(runs(cx, &followed.tracked, width));
    }
    let mut status = status(cx, s.state()).spans;
    if s.state().next().is_some() {
        status.push(t.span(Role::Dim, "   x sets it"));
    }
    lines.push(label(t, "Status", names, status));
    lines
}

/// The runs that first and last held it, each with its version, and whether the version that is
/// installed now has looked since.
fn runs(cx: &Cx<'_>, tracked: &Tracked, width: u16) -> Vec<Line<'static>> {
    let (t, names) = (cx.theme, super::detail::NAMES);
    let (first, last) = (tracked.first.as_ref(), tracked.last.as_ref());
    let mut lines = vec![
        label(t, "First run", names, shown_by(t, first, false)),
        label(t, "Last run", names, shown_by(t, last, true)),
    ];
    let mine = cx.doc.fastgate.as_str();
    if last.is_some_and(|by| by.fastgate != mine) {
        let text = format!("{mine} has not looked yet. It does when the next run here ends.");
        lines.extend(told(t, "", &text, width, names));
    }
    lines
}

impl Improve {
    /// The project's name after its dot, as every list that names it.
    pub(super) fn project(&self, cx: &Cx<'_>, s: &Suggestion, width: u16) -> Line<'static> {
        match (&s.unit, &s.project) {
            (Some(unit), Some(name)) => {
                let dot = Some(cx.theme.project(&unit.project));
                dotted(dot, fmt::fit(name, usize::from(width).saturating_sub(2)))
            }
            // The dot's room stays, so every name starts in one column.
            (None, Some(name)) => {
                dotted(None, fmt::fit(name, usize::from(width).saturating_sub(2)))
            }
            (_, None) => Line::from(dash(cx.theme)),
        }
    }
}

/// Its status in words: open ones in the colour of what is left to do, closed ones dim. One worked
/// out by this page has none.
pub(super) fn status(cx: &Cx<'_>, state: State) -> Line<'static> {
    let Some(words) = state.words() else {
        return Line::from(dash(cx.theme));
    };
    let role = match state {
        State::NotAddressed => Role::Warn,
        State::InProgress => Role::Info,
        State::Fixed => Role::Ok,
        State::Dropped | State::Gone | State::Unknown => Role::Dim,
        State::NotStarted | State::Live => Role::Text,
    };
    Line::from(cx.theme.span(role, words))
}

/// The order the Status sort takes: what needs a person first, then what is open, then closed.
pub(super) fn rank(state: State) -> Option<u64> {
    Some(match state {
        State::Live => return None,
        State::NotAddressed => 0,
        State::InProgress => 1,
        State::NotStarted => 2,
        State::Unknown => 3,
        State::Fixed => 4,
        State::Dropped => 5,
        State::Gone => 6,
    })
}

pub(super) fn evidence(cx: &Cx<'_>, of: Evidence) -> Line<'static> {
    let role = match of {
        Evidence::Strong => Role::Text,
        Evidence::Fair => Role::Dim,
    };
    Line::from(cx.theme.span(role, of.word()))
}
