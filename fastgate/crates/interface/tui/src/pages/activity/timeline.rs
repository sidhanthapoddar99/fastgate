//! What the tabs with a graph over time share: one row per slot, the newest first, so the row
//! selected is the slot the graph marks, and the time under the graph.

use super::data::{Data, GUTTER};
use super::say;
use super::sums::{Slot, Span};
use super::tabs::{agents, machine};
use crate::cx::Cx;
use crate::model::look::Tab;
use crate::pages::{Drawn, Item, RowKey};
use crate::theme::Theme;
use crate::widgets::chart::{Axes, time_axis};
use crate::widgets::stacks::Spacing;
use ratatui::text::Line;

/// The slot of a row.
pub(super) fn slot(data: &Data, at: usize) -> Option<&Slot> {
    let last = data.slots.len().checked_sub(1)?;
    data.slots.get(last.checked_sub(at)?)
}

pub(super) fn cells(
    cx: &Cx<'_>,
    data: &Data,
    at: usize,
    drawn: Drawn<'_>,
    cell: impl Fn(&Theme, &Slot, &str) -> Line<'static>,
) -> Vec<Line<'static>> {
    let Some(s) = slot(data, at) else {
        return Vec::new();
    };
    let when = || Line::raw(say::slot(cx, s.span));
    if !s.held {
        return vec![when(), say::missing(cx.theme)];
    }
    drawn.row(|name, _| match name {
        "When" => when(),
        _ => cell(cx.theme, s, name),
    })
}

/// The slot of the selected row, as a place from the oldest.
pub(super) fn cursor(data: &Data, at: Option<usize>) -> Option<usize> {
    let last = data.slots.len().checked_sub(1)?;
    last.checked_sub(at?)
}

pub(super) fn items(cx: &Cx<'_>, data: &Data) -> Vec<Item> {
    data.slots
        .iter()
        .rev()
        .map(|s| {
            let name = say::slot(cx, s.span);
            Item {
                key: RowKey(format!("slot:{name}")),
                group: 0,
                find: name.to_lowercase(),
                vals: Vec::new(),
            }
        })
        .collect()
}

/// The cells for the bars in the box the open tab draws its chart in: Summary's under the list,
/// the others across the page, Agents and Machine after their names.
pub(super) fn chart_cells(cx: &Cx<'_>) -> u16 {
    let width = match cx.scope.look.tab {
        Tab::Summary => cx.list,
        Tab::Agents => cx.wide.saturating_sub(agents::NAMES),
        Tab::Machine => cx.wide.saturating_sub(machine::NAMES),
        Tab::Runs | Tab::Calendar => cx.wide,
    };
    width.saturating_sub(GUTTER)
}

/// The cells the bars take and how they stand in them.
pub(super) fn spacing(data: &Data, width: u16) -> (u16, Spacing) {
    let cells = width.saturating_sub(GUTTER);
    (cells, Spacing::of(data.slots.len(), cells))
}

/// When the first slot began at the left, and `now` at the right.
pub(super) fn axis(cx: &Cx<'_>, t: &Theme, data: &Data, cells: u16) -> Line<'static> {
    let from = match data.slots.first().map(|s| s.span) {
        Some(Span::Hours { from, .. }) => format!("{from:02}:00"),
        Some(span) => say::slot(cx, span),
        None => String::new(),
    };
    let axes = Axes {
        from,
        to: "now".into(),
        full: " ".repeat(usize::from(GUTTER) - 1),
        ..Axes::default()
    };
    time_axis(t, &axes, cells)
}

/// `an hour`, `every 2 hours`, `a day` or `a week`, for a graph's title.
pub(super) fn each(data: &Data) -> String {
    match data.slots.first().map(|s| s.span) {
        Some(Span::Hours { from, to }) if from == to => "an hour".into(),
        Some(Span::Hours { from, to }) => format!("every {} hours", to - from + 1),
        Some(Span::Week { .. }) => "a week".into(),
        _ => "a day".into(),
    }
}

/// Pads each line of a graph to `cells`, so the scale beside them stands in one column.
pub(super) fn padded(mut lines: Vec<Line<'static>>, cells: u16) -> Vec<Line<'static>> {
    for line in &mut lines {
        let short = usize::from(cells).saturating_sub(line.width());
        line.push_span(" ".repeat(short));
    }
    lines
}
