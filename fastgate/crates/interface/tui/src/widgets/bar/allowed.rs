//! What is in use, what is allowed and the most that could be, on one line.

use super::{LINE, NOT_KNOWN, RAIL, run, shown};
use crate::theme::{Role, Theme};
use ratatui::text::Span;

/// What is not allowed now, and could be.
const MORE: &str = "┈";

/// `━━━━──┈┈┈┈`: `used` as a thick line, what is allowed beyond it as a thin one, and up to `most`
/// dots. Each of them shows by its sign alone. Where nobody knows what is in use, what is allowed is
/// `╌`.
pub(crate) fn allowed(
    t: &Theme,
    (used, allowed, most): (Option<f64>, f64, f64),
    cells: u16,
) -> Vec<Span<'static>> {
    let cells = usize::from(cells);
    // Any of it shows, and only all of it fills the last cell.
    let until = |n: f64| {
        let share = if most > 0.0 { n / most } else { 0.0 };
        let filled = (share.clamp(0.0, 1.0) * cells as f64).round() as usize;
        let room = cells.saturating_sub(usize::from(share < 1.0));
        filled.max(usize::from(share > 0.0)).min(room)
    };
    let (line, rail) = match used {
        Some(used) => (until(used), RAIL),
        None => (0, NOT_KNOWN),
    };
    let end = until(allowed).max(line);
    shown(vec![
        run(t.style(Role::Measure), LINE, line),
        run(t.style(Role::Dim), rail, end - line),
        run(t.track(), MORE, cells - end),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Scheme;
    use crate::widgets::plain;

    #[test]
    fn the_bar_shows_what_is_in_use_what_is_allowed_and_the_most() {
        let drawn = |used, now, most, cells| {
            let t = Theme::exact(Scheme::Violet);
            plain(&allowed(&t, (used, now, most), cells))
        };
        assert_eq!(drawn(Some(11.4), 16.0, 28.0, 14), "━━━━━━──┈┈┈┈┈┈");
        assert_eq!(drawn(Some(0.1), 27.9, 28.0, 7), "━─────┈");
        assert_eq!(drawn(Some(28.0), 28.0, 28.0, 7), "━━━━━━━");
        assert_eq!(drawn(Some(0.0), 0.0, 28.0, 7), "┈┈┈┈┈┈┈");
        // Its tests started programs of their own.
        assert_eq!(drawn(Some(20.0), 14.0, 28.0, 14), "━━━━━━━━━━┈┈┈┈");
        assert_eq!(drawn(None, 14.0, 28.0, 14), "╌╌╌╌╌╌╌┈┈┈┈┈┈┈");
        assert_eq!(drawn(Some(3.0), 7.0, 0.0, 3), "┈┈┈");
        assert_eq!(drawn(Some(3.0), 7.0, 9.0, 0), "");
    }
}
