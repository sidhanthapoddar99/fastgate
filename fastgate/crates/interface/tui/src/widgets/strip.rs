//! Small charts: one cell per day, and columns over time.

use crate::theme::{Role, Theme};
use ratatui::text::{Line, Span};

const STEPS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
/// The step that stands for the days before.
const LEVEL: f64 = 4.0;
const NO_RUN: &str = "·";

/// From zero to the highest. `▁` is 0, and everything above it is higher. `·` is a day with
/// nothing to say.
pub(crate) fn from_zero(values: &[Option<u64>]) -> String {
    let top = values.iter().flatten().copied().max().unwrap_or(0);
    let step = |v: u64| match v {
        0 => 1,
        _ => 1 + (v as f64 / top as f64 * 7.0).ceil() as usize,
    };
    values
        .iter()
        .map(|v| v.map_or(NO_RUN, |v| STEPS[step(v).min(8)]))
        .collect()
}

/// `▄` is `before`, each step 10 %. Without one, the middle of the days themselves.
pub(crate) fn around(values: &[Option<u64>], before: Option<u64>) -> String {
    let own = || {
        let mut known: Vec<u64> = values.iter().flatten().copied().collect();
        known.sort_unstable();
        known.get(known.len().saturating_sub(1) / 2).copied()
    };
    let Some(level) = before.filter(|b| *b > 0).or_else(own).filter(|b| *b > 0) else {
        return values
            .iter()
            .map(|v| v.map_or(NO_RUN, |_| STEPS[4]))
            .collect();
    };
    let step = |v: u64| {
        let moved = ((v as f64 / level as f64 - 1.0) * 10.0).round();
        (LEVEL + moved).clamp(1.0, 8.0) as usize
    };
    values
        .iter()
        .map(|v| v.map_or(NO_RUN, |v| STEPS[step(v)]))
        .collect()
}

/// `rows` lines, oldest left, `top` a full column. A cell with no reading stays empty with `?`
/// at its foot. A 0 is a faint line at the foot.
pub(crate) fn columns(
    t: &Theme,
    values: &[Option<f64>],
    top: f64,
    rows: u16,
) -> Vec<Line<'static>> {
    let rows = usize::from(rows);
    let filled = |v: f64| {
        let share = if top > 0.0 { v / top } else { 0.0 };
        let eighths = (share.clamp(0.0, 1.0) * (rows * 8) as f64).round() as usize;
        eighths.max(usize::from(v > 0.0))
    };
    (0..rows)
        .map(|row| {
            let below = rows - 1 - row;
            values
                .iter()
                .map(|v| match v.filter(|v| v.is_finite()) {
                    None if below == 0 => t.span(Role::Dim, "?"),
                    None => Span::raw(" "),
                    Some(v) if below == 0 && filled(v) == 0 => Span::styled(STEPS[1], t.rail()),
                    Some(v) => {
                        let here = filled(v).saturating_sub(below * 8).min(8);
                        t.span(Role::Measure, STEPS[here])
                    }
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Scheme;
    use crate::widgets::plain;

    #[test]
    fn from_zero_shows_a_0_a_gap_and_the_highest_apart() {
        assert_eq!(from_zero(&[Some(0), None, Some(1), Some(700)]), "▁·▂█");
        assert_eq!(from_zero(&[Some(0), Some(0)]), "▁▁");
        assert_eq!(from_zero(&[]), "");
        assert_eq!(from_zero(&[Some(9)]), "█");
    }

    #[test]
    fn a_steady_target_is_flat_and_a_slower_one_climbs() {
        let flat = [Some(99), Some(101), None, Some(100)];
        assert_eq!(around(&flat, Some(100)), "▄▄·▄");
        let slower = [151, 154, 158, 169, 190, 194, 192].map(Some);
        assert_eq!(around(&slower, Some(131)), "▆▆▆▇███");
        assert_eq!(around(&[Some(1)], Some(100)), "▁");
        assert_eq!(around(&flat, None), "▄▄·▄", "against its own middle");
        assert_eq!(around(&[None, None], None), "··");
        assert_eq!(around(&[Some(0)], Some(0)), "▄");
    }

    #[test]
    fn a_missing_reading_is_a_gap_and_not_an_idle_machine() {
        let t = Theme::exact(Scheme::Violet);
        let read = |values: &[Option<f64>], rows| -> Vec<String> {
            columns(&t, values, 32.0, rows)
                .iter()
                .map(|l| plain(&l.spans))
                .collect()
        };
        let values = [Some(32.0), None, Some(0.0), Some(0.01), Some(20.0)];
        assert_eq!(read(&values, 2), ["█   ▂", "█?▁▁█"]);
        assert_eq!(read(&values, 1), ["█?▁▁▅"]);
        assert_eq!(read(&[], 2), ["", ""]);
        assert!(read(&values, 0).is_empty());
    }
}
