//! Bar charts with a bar per hour or per day: each bar a stack of parts in their own colours, a bar
//! with no numbers marked as missing at its foot, never drawn as zero, and the selected bar
//! marked under the floor.

use crate::theme::{Role, Theme};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

/// The lower half of a cell, and a whole one.
const LOWER: &str = "▄";
const WHOLE: &str = "█";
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
    /// The widest bars that put `count` of them in `cells` with an empty cell between two, so
    /// neighbours never touch. Only where even bars of one cell leave no room for the gaps do they
    /// stand side by side; the caller makes fewer, wider slots before that, with [`Self::fits`].
    pub(crate) fn of(count: usize, cells: u16) -> Self {
        let count = u16::try_from(count.max(1)).unwrap_or(u16::MAX);
        // The last bar needs no gap after it.
        let roomy = (cells + 1) / count;
        match roomy {
            0..=1 => Self { each: 1, gap: 0 },
            _ => Self {
                each: (roomy - 1).min(16),
                gap: 1,
            },
        }
    }

    /// Whether `count` bars of one cell, with a cell between two, fit in `cells`.
    pub(crate) fn fits(count: usize, cells: u16) -> bool {
        count.saturating_mul(2).saturating_sub(1) <= usize::from(cells)
    }

    /// The cells from the left edge to where bar `at` starts.
    pub(crate) fn start(self, at: usize) -> usize {
        at * usize::from(self.each + self.gap)
    }
}

/// `rows` lines of bars, oldest left, `top` a full bar. Each bar is a stack of half cells, and its
/// parts share them by largest remainder, so a part never vanishes while a smaller one shows. A
/// value above 0 shows at least one half. Two parts in one cell show as its lower and upper half.
pub(crate) fn bars(
    t: &Theme,
    columns: &[Bar],
    top: f64,
    rows: u16,
    spacing: Spacing,
) -> Vec<Line<'static>> {
    let halves: Vec<Option<Vec<Style>>> = columns
        .iter()
        .map(|bar| {
            let parts = bar.as_ref()?;
            let values: Vec<f64> = parts.iter().map(|p| p.0).collect();
            let shares = shares(&values, height(&values, top, rows));
            let stack = parts
                .iter()
                .zip(shares)
                .flat_map(|((_, style), n)| vec![*style; n]);
            Some(stack.collect())
        })
        .collect();
    (0..usize::from(rows))
        .rev()
        .map(|row| {
            let mut line = Line::default();
            for (at, bar) in halves.iter().enumerate() {
                if at > 0 {
                    line.push_span(Span::raw(" ".repeat(usize::from(spacing.gap))));
                }
                let span = cell(t, bar.as_deref(), row);
                line.push_span(Span::styled(
                    span.content.repeat(usize::from(spacing.each)),
                    span.style,
                ));
            }
            line
        })
        .collect()
}

/// How many half cells a bar of these parts takes in `rows` lines that hold `top`.
pub(crate) fn height(values: &[f64], top: f64, rows: u16) -> usize {
    let sum: f64 = values.iter().filter(|v| v.is_finite() && **v > 0.0).sum();
    let most = usize::from(rows) * 2;
    if sum <= 0.0 || top <= 0.0 {
        return 0;
    }
    let halves = ((sum / top).clamp(0.0, 1.0) * most as f64).round() as usize;
    halves.clamp(1, most)
}

/// `units` shared out among the values by largest remainder: each takes the whole units of its
/// share, and those left go to the largest remainders, the larger value first on a tie. A larger
/// value never gets fewer than a smaller one.
pub(crate) fn shares(values: &[f64], units: usize) -> Vec<usize> {
    let valid = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
    let sum: f64 = values.iter().map(|v| valid(*v)).sum();
    if sum <= 0.0 {
        return vec![0; values.len()];
    }
    let quotas: Vec<f64> = values
        .iter()
        .map(|v| valid(*v) / sum * units as f64)
        .collect();
    let mut given: Vec<usize> = quotas.iter().map(|q| q.floor() as usize).collect();
    let mut order: Vec<usize> = (0..values.len()).filter(|i| quotas[*i] > 0.0).collect();
    order.sort_by(|a, b| {
        let rest = |i: usize| quotas[i] - quotas[i].floor();
        rest(*b)
            .total_cmp(&rest(*a))
            .then(quotas[*b].total_cmp(&quotas[*a]))
    });
    let left = units.saturating_sub(given.iter().sum());
    for i in order.into_iter().take(left) {
        given[i] += 1;
    }
    given
}

/// The cell of line `row` from the floor: its lower half is unit `2 × row`, its upper half the
/// next. Without colour a cell with two parts is whole, since no colour can tell them apart.
fn cell(t: &Theme, halves: Option<&[Style]>, row: usize) -> Span<'static> {
    let Some(halves) = halves else {
        return match row {
            0 => t.span(Role::Dim, MISSING),
            _ => Span::raw(" "),
        };
    };
    match (halves.get(2 * row), halves.get(2 * row + 1)) {
        (None, _) => Span::raw(" "),
        (Some(low), None) => Span::styled(LOWER, *low),
        (Some(low), Some(high)) if low == high || t.is_plain() => Span::styled(WHOLE, *low),
        (Some(low), Some(high)) => Span::styled(LOWER, low.bg(high.fg.unwrap_or_default())),
    }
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
    use crate::theme::{Role, Scheme};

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
    fn a_part_never_vanishes_while_a_smaller_one_is_drawn() {
        // Claude 38, Codex 19, Antigravity 14, CI 11 in eight halves.
        assert_eq!(shares(&[38.0, 19.0, 14.0, 11.0], 8), [4, 2, 1, 1]);
        // Too few halves for all: the smallest give way first, never a larger one.
        assert_eq!(shares(&[38.0, 19.0, 14.0, 11.0], 3), [1, 1, 1, 0]);
        assert_eq!(shares(&[1.0, 1.0, 1.0], 2), [1, 1, 0]);
        assert_eq!(shares(&[0.0, 5.0, f64::NAN], 4), [0, 4, 0]);
        assert_eq!(shares(&[], 4), Vec::<usize>::new());
        for units in 0..40 {
            let values = [500.0, 3.0, 40.0, 1.0, 12.0, 12.0];
            let given = shares(&values, units);
            assert_eq!(given.iter().sum::<usize>(), units);
            for (a, b) in [(0, 2), (2, 4), (4, 1), (1, 3), (4, 5)] {
                assert!(given[a] >= given[b], "{units}: {given:?}");
            }
        }
    }

    #[test]
    fn the_drawn_halves_match_the_counts_with_small_parts() {
        let t = Theme::exact(Scheme::Violet);
        let colours = [Role::Ok, Role::Bad, Role::Warn, Role::Accent].map(|r| t.style(r));
        let counts = [38.0, 19.0, 14.0, 11.0];
        let bar = Some(counts.iter().zip(colours).map(|(v, c)| (*v, c)).collect());
        let lines = bars(&t, &[bar], 82.0, 4, Spacing { each: 1, gap: 0 });
        // Each part's halves, read from the floor up through the fore and the background.
        let mut drawn = [0; 4];
        for line in lines.iter().rev() {
            let span = &line.spans[0];
            let halves: Vec<Option<ratatui::style::Color>> = match span.content.as_ref() {
                "█" => vec![span.style.fg, span.style.fg],
                "▄" => vec![span.style.fg]
                    .into_iter()
                    .chain(span.style.bg.map(Some))
                    .collect(),
                _ => Vec::new(),
            };
            for fg in halves {
                let part = colours
                    .iter()
                    .position(|c| c.fg == fg)
                    .expect("a part's colour");
                drawn[part] += 1;
            }
        }
        assert_eq!(drawn, [4, 2, 1, 1], "{lines:?}");
        assert_eq!(drawn.to_vec(), shares(&counts, height(&counts, 82.0, 4)));
    }

    #[test]
    fn the_spacing_fits_the_bars_in_the_cells() {
        assert_eq!(Spacing::of(30, 90), Spacing { each: 2, gap: 1 });
        assert_eq!(Spacing::of(92, 90), Spacing { each: 1, gap: 0 });
        assert_eq!(Spacing::of(7, 90), Spacing { each: 12, gap: 1 });
        assert!(Spacing::of(30, 90).start(30) <= 90 + 1);
        // Two cells for each of 24 hours: bars of one cell with a gap, not two touching.
        assert_eq!(Spacing::of(24, 57), Spacing { each: 1, gap: 1 });
        assert!(Spacing::fits(24, 47) && !Spacing::fits(24, 46));
    }

    #[test]
    fn no_two_neighbouring_bars_touch_wherever_they_fit_with_a_gap() {
        let t = Theme::plain(Scheme::Violet);
        for (count, cells) in [(24, 47), (24, 57), (15, 60), (7, 90), (30, 61), (92, 200)] {
            assert!(Spacing::fits(count, cells), "{count} in {cells}");
            let spacing = Spacing::of(count, cells);
            let full: Vec<Bar> = (0..count)
                .map(|_| Some(vec![(1.0, Style::new())]))
                .collect();
            let line = text(&bars(&t, &full, 1.0, 1, spacing)).remove(0);
            assert!(
                line.chars().count() <= usize::from(cells),
                "{count} in {cells}: {line}"
            );
            // Every bar stands alone: its cells, then a blank one before the next.
            let blocks: Vec<&str> = line.split(' ').filter(|b| !b.is_empty()).collect();
            assert_eq!(blocks.len(), count, "{count} in {cells}: {line}");
        }
    }
}
