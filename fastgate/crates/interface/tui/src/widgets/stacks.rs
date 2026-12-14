//! Bar charts with a bar per hour or per day: each bar a stack of parts in their own colours, a bar
//! with no numbers marked as missing at its foot, never drawn as zero, and the selected bar
//! marked under the floor.

use crate::theme::{Role, Theme};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

/// Blocks from the floor of a cell, by eighths.
const EIGHTHS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
/// The foot of a bar that has no numbers.
const MISSING: &str = "·";
/// Under the selected bar.
const CURSOR: &str = "▲";

/// One bar: its parts from the floor up. `None`: no numbers then.
pub(crate) type Bar = Option<Vec<(f64, Style)>>;

/// How wide each bar is and the cells between two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Spacing {
    pub(crate) each: u16,
    pub(crate) gap: u16,
}

impl Spacing {
    /// The widest bars that put `count` of them in `cells`: a gap of one while bars are wider than
    /// two cells, else none.
    pub(crate) fn of(count: usize, cells: u16) -> Self {
        let count = u16::try_from(count.max(1)).unwrap_or(u16::MAX);
        let roomy = cells / count;
        match roomy {
            0..=2 => Self {
                each: roomy.max(1),
                gap: 0,
            },
            _ => Self {
                each: (roomy - 1).min(16),
                gap: 1,
            },
        }
    }

    /// The cells from the left edge to where bar `at` starts.
    pub(crate) fn start(self, at: usize) -> usize {
        at * usize::from(self.each + self.gap)
    }
}

/// `rows` lines of bars, oldest left, `top` a full bar. A value above 0 shows at least an eighth.
/// Where one cell holds two parts, the part at the cell's middle gives its colour.
pub(crate) fn bars(
    t: &Theme,
    columns: &[Bar],
    top: f64,
    rows: u16,
    spacing: Spacing,
) -> Vec<Line<'static>> {
    let rows = usize::from(rows);
    let eighths = |v: f64| {
        let share = if top > 0.0 { v / top } else { 0.0 };
        (share.clamp(0.0, 1.0) * (rows * 8) as f64).round() as usize
    };
    // Each bar as the eighth where each of its parts ends, from the floor.
    let ends: Vec<Option<Vec<(usize, Style)>>> = columns
        .iter()
        .map(|bar| {
            let parts = bar.as_ref()?;
            let mut sum = 0.0;
            let mut ends: Vec<(usize, Style)> = parts
                .iter()
                .map(|(value, style)| {
                    sum += value;
                    (eighths(sum), *style)
                })
                .collect();
            if let Some(last) = ends.last_mut()
                && sum > 0.0
            {
                last.0 = last.0.max(1);
            }
            Some(ends)
        })
        .collect();
    (0..rows)
        .rev()
        .map(|row| {
            let mut line = Line::default();
            for (at, bar) in ends.iter().enumerate() {
                if at > 0 {
                    line.push_span(Span::raw(" ".repeat(usize::from(spacing.gap))));
                }
                let span = cell(t, bar.as_deref(), row * 8, row == 0);
                line.push_span(Span::styled(
                    span.content.repeat(usize::from(spacing.each)),
                    span.style,
                ));
            }
            line
        })
        .collect()
}

fn cell(t: &Theme, ends: Option<&[(usize, Style)]>, floor: usize, foot: bool) -> Span<'static> {
    let Some(ends) = ends else {
        return match foot {
            true => t.span(Role::Dim, MISSING),
            false => Span::raw(" "),
        };
    };
    let height = ends.last().map_or(0, |e| e.0);
    let fill = height.saturating_sub(floor).min(8);
    if fill == 0 {
        return Span::raw(" ");
    }
    let middle = floor + fill.div_ceil(2);
    let style = ends
        .iter()
        .find(|(end, _)| *end >= middle)
        .map_or(Style::new(), |e| e.1);
    Span::styled(EIGHTHS[fill], style)
}

/// The line under the floor: the mark under the selected bar.
pub(crate) fn cursor(t: &Theme, at: Option<usize>, spacing: Spacing) -> Line<'static> {
    let Some(at) = at else {
        return Line::default();
    };
    let lead = spacing.start(at) + usize::from(spacing.each.saturating_sub(1) / 2);
    Line::from(vec![
        Span::raw(" ".repeat(lead)),
        t.span(Role::Accent, CURSOR),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Scheme;

    fn text(lines: &[Line<'_>]) -> Vec<String> {
        let cells = |l: &Line<'_>| l.spans.iter().map(|s| s.content.as_ref()).collect();
        lines.iter().map(cells).collect()
    }

    #[test]
    fn a_bar_without_numbers_is_missing_and_a_zero_is_blank() {
        let t = Theme::exact(Scheme::Violet);
        let bars = bars(
            &t,
            &[
                None,
                Some(vec![(0.0, Style::new())]),
                Some(vec![(4.0, Style::new())]),
            ],
            4.0,
            2,
            Spacing { each: 1, gap: 1 },
        );
        assert_eq!(text(&bars), ["    █", "·   █"]);
    }

    #[test]
    fn the_spacing_fits_the_bars_in_the_cells() {
        assert_eq!(Spacing::of(30, 90), Spacing { each: 2, gap: 1 });
        assert_eq!(Spacing::of(92, 90), Spacing { each: 1, gap: 0 });
        assert_eq!(Spacing::of(7, 90), Spacing { each: 11, gap: 1 });
        assert!(Spacing::of(30, 90).start(30) <= 90 + 1);
    }
}
