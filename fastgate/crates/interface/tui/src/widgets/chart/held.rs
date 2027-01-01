//! What was allowed over time with what was in use of it, one column for each step.

use super::{EIGHTHS, MISSING};
use crate::theme::{Role, Theme};
use ratatui::text::{Line, Span};

/// What was allowed and not in use. A sign of its own, so that it shows without colour too.
pub(crate) const ALLOWED: &str = "░";

/// One step. `None` in `used`: nobody looked then.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Held {
    pub(crate) allowed: f64,
    pub(crate) used: Option<f64>,
}

/// `rows` lines of columns, oldest left, `top` a full column. What is in use fills its column by
/// eighths of a cell, and what is allowed beyond it by whole cells.
pub(crate) fn held(t: &Theme, columns: &[Held], top: f64, rows: u16) -> Vec<Line<'static>> {
    let rows = usize::from(rows);
    let of = |n: f64, parts: usize| {
        let share = if top > 0.0 { n / top } else { 0.0 };
        let filled = (share.clamp(0.0, 1.0) * (rows * parts) as f64).round() as usize;
        filled.max(usize::from(n > 0.0))
    };
    let cell = |column: &Held, row: usize| {
        let used = of(column.used.unwrap_or(0.0), 8);
        match used.saturating_sub(row * 8).min(8) {
            0 if row == 0 && column.used.is_none() => t.span(Role::Dim, MISSING),
            0 if row < of(column.allowed, 1) => t.span(Role::Dim, ALLOWED),
            0 => Span::raw(" "),
            part => t.span(Role::Measure, EIGHTHS[part]),
        }
    };
    let line = |row: usize| {
        let cells = columns.iter().map(|column| cell(column, row));
        Line::from(cells.collect::<Vec<_>>())
    };
    (0..rows).rev().map(line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Scheme;
    use crate::widgets::plain;

    #[test]
    fn what_is_in_use_stands_in_what_is_allowed_and_a_step_without_a_look_is_marked() {
        let t = Theme::exact(Scheme::Violet);
        let of = |allowed, used| Held { allowed, used };
        let columns = [
            of(4.0, None),
            of(8.0, None),
            of(8.0, Some(2.0)),
            of(12.0, Some(8.0)),
            of(16.0, Some(0.0)),
            of(4.0, Some(6.0)),
        ];
        let lines: Vec<String> = held(&t, &columns, 16.0, 4)
            .iter()
            .map(|line| plain(&line.spans))
            .collect();
        assert_eq!(lines, ["    ░ ", "   ░░ ", " ░░█░▄", "··▄█░█"]);
    }
}
