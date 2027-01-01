//! Charts over time, shared by every page that has one: an area of columns in eighth blocks, its
//! lowest layer in a colour of its own, and a column without a reading marked as missing, never
//! drawn as zero.

use crate::theme::{Role, Theme};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

mod held;

pub(crate) use held::{ALLOWED, Held, held};

/// Blocks from the floor of a cell, by eighths.
const EIGHTHS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
/// The foot of a column that has no reading.
const MISSING: &str = "·";

/// One column: the whole value and the part of it at the bottom, in the units of the chart's top.
/// `None`: nothing was read then.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Stack {
    pub(crate) all: f64,
    pub(crate) part: f64,
}

/// How the two layers look.
pub(crate) struct Layers {
    pub(crate) part: Style,
    pub(crate) rest: Style,
}

/// `rows` lines of columns, oldest left, `top` a full column. A value above 0 shows at least an
/// eighth. The part is drawn under the rest, and where one cell holds both edges the larger
/// share of the cell gives its colour.
pub(crate) fn area(
    t: &Theme,
    columns: &[Option<Stack>],
    top: f64,
    rows: u16,
    layers: &Layers,
) -> Vec<Line<'static>> {
    let rows = usize::from(rows);
    let eighths = |v: f64| {
        let share = if top > 0.0 { v / top } else { 0.0 };
        let n = (share.clamp(0.0, 1.0) * (rows * 8) as f64).round() as usize;
        n.max(usize::from(v > 0.0))
    };
    let heights: Vec<Option<(usize, usize)>> = columns
        .iter()
        .map(|c| c.map(|c| (eighths(c.all), eighths(c.part.min(c.all)))))
        .collect();
    (0..rows)
        .rev()
        .map(|row| {
            let floor = row * 8;
            let spans = heights.iter().map(|h| cell(t, *h, floor, row == 0, layers));
            Line::from(spans.collect::<Vec<_>>())
        })
        .collect()
}

fn cell(
    t: &Theme,
    height: Option<(usize, usize)>,
    floor: usize,
    foot: bool,
    layers: &Layers,
) -> Span<'static> {
    let Some((all, part)) = height else {
        return match foot {
            true => t.span(Role::Dim, MISSING),
            false => Span::raw(" "),
        };
    };
    let fill = |h: usize| h.saturating_sub(floor).min(8);
    let (all, part) = (fill(all), fill(part));
    match (all, part) {
        (0, _) => Span::raw(" "),
        (8, 8) => Span::styled(EIGHTHS[8], layers.part),
        (8, 0) => Span::styled(EIGHTHS[8], layers.rest),
        // The part's edge, with the rest above it as the cell's ground.
        (8, p) => Span::styled(EIGHTHS[p], layers.part.bg(fg(layers.rest))),
        (a, p) if p * 2 >= a => Span::styled(EIGHTHS[a], layers.part),
        (a, _) => Span::styled(EIGHTHS[a], layers.rest),
    }
}

/// What the axes of a chart say: the value of a full column and of half a one at the right, and
/// the time of the first and the last column under it.
#[derive(Default)]
pub(crate) struct Axes {
    pub(crate) full: String,
    pub(crate) half: String,
    pub(crate) from: String,
    pub(crate) to: String,
    /// Lines at the left of the rows, from the top, such as the name and the value now.
    pub(crate) names: Vec<Line<'static>>,
    pub(crate) names_width: u16,
}

impl Axes {
    /// The values of a full and of half a column, with no time under them.
    pub(crate) fn scale(full: String, half: String) -> Self {
        Self {
            full,
            half,
            ..Self::default()
        }
    }

    /// The cells at the right that the values take, a space before them.
    pub(crate) fn gutter(&self) -> u16 {
        let widest = [&self.full, &self.half]
            .map(|s| crate::fmt::cells(s))
            .into_iter()
            .max();
        u16::try_from(widest.unwrap_or(0).max(1) + 1).unwrap_or(u16::MAX)
    }
}

/// The area of [`area`] in `width` cells, with a guide at the top and in the middle, the values
/// at the right level with them and `0` at the floor. `before`: the blank columns that come
/// before the first reading, which are not missing.
pub(crate) fn framed(
    t: &Theme,
    (columns, before): (&[Option<Stack>], usize),
    (top, rows): (f64, u16),
    layers: &Layers,
    axes: &Axes,
) -> Vec<Line<'static>> {
    let mut lines = area(t, columns, top, rows, layers);
    for line in &mut lines {
        line.spans.insert(0, Span::raw(" ".repeat(before)));
    }
    scaled(t, lines, axes)
}

/// Lines of a chart, all as wide, with a guide at the top and in the middle, the names of
/// `axes` at the left and its values at the right, level with the guides, and `0` at the floor.
pub(crate) fn scaled(t: &Theme, mut lines: Vec<Line<'static>>, axes: &Axes) -> Vec<Line<'static>> {
    let gutter = usize::from(axes.gutter());
    let last = lines.len().saturating_sub(1);
    let middle = last / 2;
    for (at, line) in lines.iter_mut().enumerate() {
        // A guide shows only through empty cells, so it never hides a value.
        if at == 0 || (at == middle && at != last) {
            for span in &mut line.spans {
                if span.content.trim().is_empty() && span.content != MISSING {
                    *span = Span::styled("┈".repeat(span.content.chars().count()), t.track());
                }
            }
        }
        if axes.names_width > 0 {
            let name = axes.names.get(at).cloned().unwrap_or_default();
            let side = crate::pages::Side::Left;
            let mut name = crate::widgets::filled(name, axes.names_width, side);
            name.spans.extend(std::mem::take(&mut line.spans));
            line.spans = name.spans;
        }
        let value = match at {
            0 => axes.full.as_str(),
            _ if at == last => "0",
            _ if at == middle => axes.half.as_str(),
            _ => "",
        };
        line.push_span(t.span(Role::Dim, format!("{value:>gutter$}")));
    }
    lines
}

/// The time under a chart of `cells` columns: its first moment at the left, its last at the right.
pub(crate) fn time_axis(t: &Theme, axes: &Axes, cells: u16) -> Line<'static> {
    let mut line = Line::raw(" ".repeat(usize::from(axes.names_width)));
    let times = crate::widgets::ends(
        Line::from(t.span(Role::Dim, axes.from.clone())),
        Line::from(t.span(Role::Dim, axes.to.clone())),
        cells,
    );
    line.spans.extend(times.spans);
    line.push_span(Span::raw(" ".repeat(usize::from(axes.gutter()))));
    line
}

fn fg(style: Style) -> ratatui::style::Color {
    style.fg.unwrap_or(ratatui::style::Color::Reset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Scheme;
    use crate::widgets::plain;

    fn drawn(columns: &[Option<Stack>], rows: u16) -> Vec<String> {
        let t = Theme::exact(Scheme::Violet);
        let layers = Layers {
            part: t.own(),
            rest: t.style(Role::Measure),
        };
        area(&t, columns, 10.0, rows, &layers)
            .iter()
            .map(|l| plain(&l.spans))
            .collect()
    }

    #[test]
    fn a_column_fills_from_the_floor_and_a_missing_one_is_marked() {
        let s = |all, part| Some(Stack { all, part });
        let lines = drawn(
            &[s(10.0, 5.0), s(5.0, 0.0), None, s(0.1, 0.0), s(0.0, 0.0)],
            2,
        );
        assert_eq!(lines, ["█    ", "██·▁ "]);
    }

    #[test]
    fn the_part_has_its_own_colour_under_the_rest() {
        let t = Theme::exact(Scheme::Violet);
        let layers = Layers {
            part: t.own(),
            rest: t.style(Role::Measure),
        };
        let one = [Some(Stack {
            all: 10.0,
            part: 2.5,
        })];
        let lines = area(&t, &one, 10.0, 2, &layers);
        assert_eq!(
            lines[1].spans[0].style.fg,
            t.own().fg,
            "the floor is fastgate's"
        );
        assert_eq!(lines[0].spans[0].style.fg, t.style(Role::Measure).fg);
    }
}
