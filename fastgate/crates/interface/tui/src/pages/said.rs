//! Lines of a box together with what the mouse reads in them: a line or a part of a bar names
//! what it stands for, and the shell shows its tip while the mouse is over it.

use ratatui::text::Line;
use std::ops::Range;

/// What a place on the screen says of itself: a title, and each fact beside its name.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Tip {
    pub(crate) title: Line<'static>,
    pub(crate) facts: Vec<(&'static str, String)>,
}

impl Tip {
    pub(crate) fn new(title: impl Into<Line<'static>>) -> Self {
        Self {
            title: title.into(),
            facts: Vec::new(),
        }
    }

    pub(crate) fn fact(mut self, name: &'static str, says: impl Into<String>) -> Self {
        self.facts.push((name, says.into()));
        self
    }

    /// The fact when there is one.
    pub(crate) fn maybe(self, name: &'static str, says: Option<String>) -> Self {
        match says {
            Some(says) => self.fact(name, says),
            None => self,
        }
    }
}

/// The lines and the cells inside a box that one tip belongs to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Hint {
    pub(crate) lines: Range<usize>,
    pub(crate) cells: Range<u16>,
    pub(crate) tip: Tip,
}

impl Hint {
    /// It speaks for a whole line, as for the row of a target, and not for a part of a bar.
    pub(crate) fn is_row(&self) -> bool {
        self.cells == WHOLE
    }
}

/// Every cell of a line.
const WHOLE: Range<u16> = 0..u16::MAX;

/// Lines in the making, each with its hints.
#[derive(Default)]
pub(crate) struct Said {
    pub(crate) lines: Vec<Line<'static>>,
    pub(crate) hints: Vec<Hint>,
}

impl Said {
    pub(crate) fn add(&mut self, lines: impl IntoIterator<Item = Line<'static>>) {
        self.lines.extend(lines);
    }

    /// A line that says the same wherever the mouse is on it.
    pub(crate) fn told(&mut self, line: Line<'static>, tip: Tip) {
        let at = self.lines.len();
        self.lines.push(line);
        self.hints.push(Hint {
            lines: at..at + 1,
            cells: WHOLE,
            tip,
        });
    }

    /// A line whose parts each say their own.
    pub(crate) fn parts(
        &mut self,
        line: Line<'static>,
        parts: impl IntoIterator<Item = (Range<u16>, Tip)>,
    ) {
        let at = self.lines.len();
        self.lines.push(line);
        let hint = |(cells, tip)| Hint {
            lines: at..at + 1,
            cells,
            tip,
        };
        self.hints.extend(parts.into_iter().map(hint));
    }

    pub(crate) fn join(&mut self, more: Self) {
        let by = self.lines.len();
        self.lines.extend(more.lines);
        self.hints.extend(moved(more.hints, by));
    }
}

/// The hints of lines that now stand `by` lines further down.
pub(crate) fn moved(hints: Vec<Hint>, by: usize) -> impl Iterator<Item = Hint> {
    hints.into_iter().map(move |h| Hint {
        lines: h.lines.start + by..h.lines.end + by,
        ..h
    })
}
