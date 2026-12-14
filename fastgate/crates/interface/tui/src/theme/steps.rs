//! Five steps of one colour, for cells that say how much by their colour alone.

use super::palettes::{Rgb, Shade};
use super::{Scheme, Theme, cube};
use ratatui::style::{Color, Style};

/// How far each step goes from the ground to the accent. The first stays clear of the ground,
/// so a little never looks like nothing.
const MIX: [f64; 5] = [0.3, 0.47, 0.64, 0.82, 1.0];

impl Theme {
    /// From dark to light: the accent mixed into the ground. `None` with 16 colours or none,
    /// where only the signs `░▒▓█` can say how much.
    pub(crate) fn steps(&self) -> Option<[Style; 5]> {
        if self.is_plain() || self.scheme == Scheme::Terminal {
            return None;
        }
        let palette = self.palette();
        let (ground, accent) = (palette.bg, palette.accent);
        let mix = |share: f64| -> Rgb {
            let one =
                |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * share).round() as u8;
            (
                one(ground.0, accent.0),
                one(ground.1, accent.1),
                one(ground.2, accent.2),
            )
        };
        Some(MIX.map(|share| {
            let rgb = mix(share);
            Style::new().fg(self.shade(Shade(rgb, cube::nearest(rgb)), Color::Reset))
        }))
    }
}

#[cfg(test)]
mod tests {
    use crate::theme::{Scheme, Theme};

    #[test]
    fn each_step_is_its_own_colour_and_none_without_enough_colours() {
        for scheme in Scheme::ALL.into_iter().filter(|s| *s != Scheme::Terminal) {
            for t in [Theme::exact(scheme), Theme::table(scheme)] {
                let steps = t.steps().expect("steps with 256 colours or more");
                let fg: Vec<_> = steps.iter().map(|s| s.fg).collect();
                for (at, colour) in fg.iter().enumerate() {
                    assert!(!fg[..at].contains(colour), "{}: {fg:?}", scheme.name());
                }
            }
        }
        assert!(Theme::exact(Scheme::Terminal).steps().is_none());
        assert!(Theme::plain(Scheme::Violet).steps().is_none());
    }
}
