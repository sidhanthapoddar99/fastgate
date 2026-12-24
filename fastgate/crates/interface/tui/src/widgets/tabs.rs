//! A row of tabs: the names of views of the same thing, with the open one marked.

use crate::fmt;
use crate::theme::Theme;
use ratatui::text::Span;
use std::ops::Range;

/// A name as it stands in its row. Without colour, brackets in place of the padding mark the one
/// that is open or in use.
pub(crate) fn worded(t: &Theme, name: &str, on: bool) -> String {
    match on && t.is_plain() {
        true => format!("[{name}]"),
        false => format!(" {name} "),
    }
}

/// The tabs with an empty cell between two, and the cells of each.
pub(crate) fn row<'a>(
    t: &Theme,
    names: impl IntoIterator<Item = (&'a str, bool)>,
) -> (Vec<Span<'static>>, Vec<Range<u16>>) {
    let (mut spans, mut places) = (Vec::new(), Vec::new());
    let mut at = 0;
    for (name, open) in names {
        if at > 0 {
            spans.push(Span::raw(" "));
            at += 1;
        }
        let text = worded(t, name, open);
        let ends = at + u16::try_from(fmt::cells(&text)).unwrap_or(0);
        places.push(at..ends);
        spans.push(Span::styled(text, t.tab(open)));
        at = ends;
    }
    (spans, places)
}
