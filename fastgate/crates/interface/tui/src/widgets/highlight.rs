//! The look of a row that stands out of a list or a table, the same on every page: the ground
//! behind it over its whole width, and a sign before it, which says it without colour too.

use crate::theme::{Role, Theme};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

/// Why a row stands out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    /// It is the one that the keys and the rest of the page speak of.
    Selected,
    /// Only the mouse is over it, and another row is selected.
    Hovered,
}

impl Why {
    /// Why the row `one` of a list stands out, if it does.
    pub(crate) fn of(one: usize, selected: Option<usize>, hovered: Option<usize>) -> Option<Self> {
        match one {
            _ if selected == Some(one) => Some(Self::Selected),
            _ if hovered == Some(one) => Some(Self::Hovered),
            _ => None,
        }
    }
}

/// Marks the row that is drawn in `row`, whose first cell takes the sign.
pub(crate) fn row(t: &Theme, buf: &mut Buffer, row: Rect, why: Why) {
    let sign = match why {
        Why::Selected => t.span(Role::Accent, "▌"),
        Why::Hovered => t.span(Role::Dim, "▎"),
    };
    buf.set_style(row, t.selected());
    buf.set_span(row.x, row.y, &sign, 1);
}
