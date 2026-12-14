//! The cells of a row: what it saves with its bar, where it is, and how sure that is.

use super::Improve;
use super::rules::{self, Evidence, Suggestion};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::Side;
use crate::theme::Role;
use crate::widgets::bar::bar;
use crate::widgets::{dash, filled, label};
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

impl Improve {
    /// What a narrow list leaves to the detail: the time and the disk it saves, and how sure
    /// that is.
    pub(super) fn beside(cx: &Cx<'_>, s: &Suggestion) -> Vec<Line<'static>> {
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
        let mut said: Vec<Span<'static>> = Vec::new();
        for text in time.into_iter().chain(disk) {
            if !said.is_empty() {
                said.push(t.span(Role::Dim, ", "));
            }
            said.push(Span::raw(text));
        }
        if said.is_empty() {
            said.push(dash(t));
        }
        vec![
            label(t, "Saves", names, said),
            label(t, "Evidence", names, evidence(cx, s.evidence).spans),
        ]
    }

    /// The one number of a narrow row: the time it saves a day, else the disk.
    pub(super) fn saves(&self, cx: &Cx<'_>, s: &Suggestion, width: u16) -> Line<'static> {
        match s.saves.time {
            Some(_) => self.time(cx, s, width),
            None => self.written(cx, s, width),
        }
    }
}

/// The target alone, or the worktree alone, when the project does not fit beside it. The detail
/// names both.
pub(super) fn place(s: &Suggestion, width: u16) -> String {
    if fmt::cells(&s.place) <= width.into() {
        return s.place.clone();
    }
    let parts = s.place.split_once(" · ").or(s.place.split_once(", "));
    parts.map_or_else(|| s.place.clone(), |(_, own)| own.to_owned())
}

pub(super) fn evidence(cx: &Cx<'_>, of: Evidence) -> Line<'static> {
    let role = match of {
        Evidence::Strong => Role::Text,
        Evidence::Fair => Role::Dim,
    };
    Line::from(cx.theme.span(role, of.word()))
}
