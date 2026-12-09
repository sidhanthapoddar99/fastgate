//! Building blocks every page shares: cards, bars, sparklines, tables and the line that says why
//! a part is not shown.

use crate::fmt::UNKNOWN;
use crate::theme::{BAR_FULL, Theme};
use fastgate_status::Part;
use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Padding, Paragraph, Row, Table, TableState, Wrap,
};

/// A rounded panel with a title. Returns the area inside it.
pub(crate) fn card(f: &mut Frame, area: Rect, title: &str, t: &Theme) -> Rect {
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(t.border()).bg(t.panel()))
        .style(Style::default().bg(t.panel()).fg(t.text()))
        .padding(Padding::horizontal(1));
    if !title.is_empty() {
        block = block.title(Line::from(vec![
            Span::raw(" "),
            Span::styled(title.to_owned(), t.s_dim().add_modifier(Modifier::BOLD)),
            Span::raw(" "),
        ]));
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

/// A bar of `cells` cells filled to `pct`, coloured by how full it is. An unknown share draws an
/// empty track with the word unknown, never an empty bar that reads as idle.
pub(crate) fn bar<'a>(t: &Theme, pct: Option<f64>, cells: usize) -> Vec<Span<'a>> {
    let cells = cells.max(1);
    let Some(pct) = pct else {
        let word = crate::fmt::fit(UNKNOWN, cells);
        let rest = cells - word.chars().count();
        return vec![
            Span::styled(word, t.s_faint()),
            Span::styled("╌".repeat(rest), t.s(t.track())),
        ];
    };
    let pct = pct.clamp(0.0, 100.0);
    let mut filled = (pct / 100.0 * cells as f64).round() as usize;
    if pct > 0.0 && filled == 0 {
        filled = 1;
    }
    let filled = filled.min(cells);
    vec![
        Span::styled(BAR_FULL.repeat(filled), t.s(t.severity(pct))),
        Span::styled(BAR_FULL.repeat(cells - filled), t.s(t.track())),
    ]
}

/// An eight-level sparkline of `values` against `top`, one cell per value; an unknown value is a
/// gap, never the lowest level.
pub(crate) fn spark(values: &[Option<f64>], top: f64) -> String {
    const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    values
        .iter()
        .map(|v| match v {
            None => ' ',
            Some(v) if top <= 0.0 => LEVELS[usize::from(*v > 0.0) * 7],
            Some(v) => LEVELS[((v / top).clamp(0.0, 1.0) * 7.0).round() as usize],
        })
        .collect()
}

/// The last `cells` values of a series, so the newest sits at the right edge.
pub(crate) fn tail<T: Clone>(values: &[T], cells: usize) -> Vec<T> {
    values[values.len().saturating_sub(cells)..].to_vec()
}

/// A table with a header, a raised selected row and the theme's colours.
pub(crate) fn table(
    f: &mut Frame,
    area: Rect,
    header: &[&str],
    widths: &[Constraint],
    rows: Vec<Row<'static>>,
    selected: Option<usize>,
    t: &Theme,
) {
    let head = Row::new(header.iter().map(|h| h.to_string()))
        .style(t.s_faint().add_modifier(Modifier::BOLD));
    let table = Table::new(rows, widths.to_vec())
        .header(head)
        .row_highlight_style(Style::default().bg(t.raised()).add_modifier(Modifier::BOLD))
        .highlight_symbol("▌")
        .highlight_spacing(ratatui::widgets::HighlightSpacing::Always)
        .column_spacing(2)
        // Spare width stays empty at the right, so a wide screen does not stretch one column.
        .flex(ratatui::layout::Flex::Start);
    let mut state = TableState::default().with_selected(selected);
    f.render_stateful_widget(table, area, &mut state);
}

/// Wrapped lines of text.
pub(crate) fn text(f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

/// A part that is not read: `none` says why there is nothing, `unknown` says why it failed.
/// Returns the part when it is read.
pub(crate) fn part<'p, T>(
    f: &mut Frame,
    area: Rect,
    part: &'p Part<T>,
    t: &Theme,
) -> Option<&'p T> {
    match part {
        Part::Read(value) => Some(value),
        Part::None { why } => {
            text(f, area, vec![Line::styled(why.clone(), t.s_dim())]);
            None
        }
        Part::Unknown { why } => {
            text(
                f,
                area,
                vec![Line::from(vec![
                    Span::styled(format!("{UNKNOWN}: "), t.s(t.warn())),
                    Span::styled(why.clone(), t.s_dim()),
                ])],
            );
            None
        }
    }
}

/// A label and its value on one line.
pub(crate) fn pair(label: &str, value: String, t: &Theme) -> Line<'static> {
    let style = if value == UNKNOWN {
        t.s_faint()
    } else {
        t.s_text()
    };
    Line::from(vec![
        Span::styled(format!("{label:<14}"), t.s_dim()),
        Span::styled(value, style),
    ])
}

/// A cell that dims the word unknown, so it never reads like a number.
pub(crate) fn cell(value: String, t: &Theme) -> ratatui::widgets::Cell<'static> {
    let style = if value == UNKNOWN {
        t.s_faint()
    } else {
        t.s_text()
    };
    ratatui::widgets::Cell::from(Span::styled(value, style))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Scheme;

    #[test]
    fn an_unknown_share_is_never_an_empty_bar() {
        let t = Theme::exact(Scheme::Violet);
        let spans = bar(&t, None, 12);
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.starts_with(UNKNOWN), "{text}");
        assert!(!text.contains(BAR_FULL));
    }

    #[test]
    fn a_sparkline_leaves_a_gap_for_an_unknown_reading() {
        assert_eq!(spark(&[Some(0.0), None, Some(10.0)], 10.0), "▁ █");
    }
}
