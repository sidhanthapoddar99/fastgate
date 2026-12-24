//! Lines in the making, with what stands in which of their cells.

use super::fold::Item;
use ratatui::text::{Line, Span};
use std::ops::Range;

/// What the mouse finds in some cells of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    Item(Item),
    /// The line of what an earlier pass answered.
    Reused,
}

#[derive(Default)]
pub(super) struct Pen {
    line: Line<'static>,
    at: usize,
    pub(super) lines: Vec<Line<'static>>,
    /// The line, the cells in it and what stands there.
    pub(super) places: Vec<(usize, Range<u16>, Place)>,
}

impl Pen {
    pub(super) fn put(&mut self, span: Span<'static>) {
        self.at += span.width();
        self.line.push_span(span);
    }

    /// Goes on at this cell of the line.
    pub(super) fn to(&mut self, cell: usize) {
        if let Some(cells) = cell.checked_sub(self.at).filter(|cells| *cells > 0) {
            self.put(Span::raw(" ".repeat(cells)));
        }
    }

    pub(super) fn place(&mut self, place: Place, spans: Vec<Span<'static>>) {
        let from = self.at;
        spans.into_iter().for_each(|span| self.put(span));
        let cell = |at: usize| u16::try_from(at).unwrap_or(u16::MAX);
        let cells = cell(from)..cell(self.at);
        self.places.push((self.lines.len(), cells, place));
    }

    pub(super) fn end(&mut self) {
        self.lines.push(std::mem::take(&mut self.line));
        self.at = 0;
    }
}
