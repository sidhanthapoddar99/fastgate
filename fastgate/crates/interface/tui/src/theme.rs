//! Colours. A theme is a small palette: surfaces, three weights of text, one accent and four
//! colours that carry meaning. `terminal` uses the terminal's own 16 colours instead, so it
//! follows the terminal's theme. Terminals without 24-bit colour get the nearest entries of the
//! 256-colour cube.

use ratatui::style::{Color, Modifier, Style};

type Rgb = (u8, u8, u8);

/// The themes on offer, in the order Settings lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Violet,
    Blue,
    Green,
    Dark,
    Grey,
    Terminal,
}

impl Scheme {
    pub const ALL: [Scheme; 6] = [
        Self::Violet,
        Self::Blue,
        Self::Green,
        Self::Dark,
        Self::Grey,
        Self::Terminal,
    ];

    /// The name the global config and `fastgate tui theme` use.
    pub fn name(self) -> &'static str {
        match self {
            Self::Violet => "violet",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Dark => "dark",
            Self::Grey => "grey",
            Self::Terminal => "terminal",
        }
    }

    /// What it looks like, in a few words.
    pub fn blurb(self) -> &'static str {
        match self {
            Self::Violet => "violet on blue-black",
            Self::Blue => "blue on navy",
            Self::Green => "green on dark teal",
            Self::Dark => "amber on true black",
            Self::Grey => "greyscale, no colour at all",
            Self::Terminal => "your terminal's own 16 colours",
        }
    }

    /// The theme with this exact name.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name.trim())
    }
}

struct Palette {
    bg: Rgb,
    panel: Rgb,
    raised: Rgb,
    border: Rgb,
    text: Rgb,
    dim: Rgb,
    faint: Rgb,
    track: Rgb,
    accent: Rgb,
    ok: Rgb,
    warn: Rgb,
    bad: Rgb,
    info: Rgb,
}

const VIOLET: Palette = Palette {
    bg: (14, 16, 22),
    panel: (19, 22, 30),
    raised: (34, 39, 54),
    border: (44, 50, 68),
    text: (214, 218, 228),
    dim: (139, 147, 167),
    faint: (84, 92, 112),
    track: (48, 54, 72),
    accent: (167, 139, 250),
    ok: (107, 207, 142),
    warn: (229, 192, 123),
    bad: (240, 113, 120),
    info: (97, 175, 239),
};

const BLUE: Palette = Palette {
    bg: (10, 15, 26),
    panel: (14, 21, 36),
    raised: (26, 40, 66),
    border: (36, 54, 86),
    text: (212, 222, 238),
    dim: (134, 152, 182),
    faint: (78, 96, 128),
    track: (38, 54, 84),
    accent: (96, 165, 250),
    ok: (110, 207, 151),
    warn: (229, 192, 123),
    bad: (240, 113, 120),
    info: (125, 211, 252),
};

const GREEN: Palette = Palette {
    bg: (10, 18, 17),
    panel: (14, 24, 23),
    raised: (26, 44, 41),
    border: (38, 60, 56),
    text: (212, 226, 221),
    dim: (134, 160, 152),
    faint: (80, 104, 98),
    track: (38, 58, 54),
    accent: (94, 214, 160),
    ok: (134, 214, 110),
    warn: (229, 192, 123),
    bad: (240, 113, 120),
    info: (103, 190, 232),
};

const DARK: Palette = Palette {
    bg: (0, 0, 0),
    panel: (8, 8, 8),
    raised: (36, 36, 36),
    border: (52, 52, 52),
    text: (222, 222, 222),
    dim: (150, 150, 150),
    faint: (96, 96, 96),
    track: (50, 50, 50),
    accent: (240, 178, 76),
    ok: (107, 207, 142),
    warn: (229, 192, 123),
    bad: (240, 113, 120),
    info: (97, 175, 239),
};

// No colour at all: how full a bar is shows as brightness.
const GREY: Palette = Palette {
    bg: (16, 16, 16),
    panel: (22, 22, 22),
    raised: (48, 48, 48),
    border: (64, 64, 64),
    text: (220, 220, 220),
    dim: (150, 150, 150),
    faint: (98, 98, 98),
    track: (56, 56, 56),
    accent: (255, 255, 255),
    ok: (140, 140, 140),
    warn: (196, 196, 196),
    bad: (255, 255, 255),
    info: (176, 176, 176),
};

/// A scheme as this terminal can draw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub scheme: Scheme,
    truecolor: bool,
}

impl Theme {
    /// The scheme, drawn in 24-bit colour when the terminal says it can.
    pub fn detect(scheme: Scheme) -> Self {
        let (_, colorterm) = fastgate_base::env::display_term();
        let ct = colorterm.to_lowercase();
        Self {
            scheme,
            truecolor: ct.contains("truecolor") || ct.contains("24bit"),
        }
    }

    /// The scheme for lines printed in the terminal's own screen: 24-bit colour when
    /// `COLORTERM` says so, the 256-colour cube when `TERM` names it, and otherwise the
    /// terminal's own 16 colours, because a terminal that claims neither may draw an indexed
    /// colour as garbage.
    pub fn inline(scheme: Scheme) -> Self {
        let (term, colorterm) = fastgate_base::env::display_term();
        let (colorterm, term) = (colorterm.to_lowercase(), term.to_lowercase());
        let truecolor = colorterm.contains("truecolor") || colorterm.contains("24bit");
        let scheme = if truecolor || term.contains("256") {
            scheme
        } else {
            Scheme::Terminal
        };
        Self { scheme, truecolor }
    }

    /// The scheme in 24-bit colour, for tests that must not depend on the terminal.
    pub fn exact(scheme: Scheme) -> Self {
        Self {
            scheme,
            truecolor: true,
        }
    }

    fn palette(&self) -> &'static Palette {
        match self.scheme {
            Scheme::Violet | Scheme::Terminal => &VIOLET,
            Scheme::Blue => &BLUE,
            Scheme::Green => &GREEN,
            Scheme::Dark => &DARK,
            Scheme::Grey => &GREY,
        }
    }

    /// The palette's colour, or `ansi` on the terminal's own colours.
    fn pick(&self, of: fn(&Palette) -> Rgb, ansi: Color) -> Color {
        if self.scheme == Scheme::Terminal {
            return ansi;
        }
        let (r, g, b) = of(self.palette());
        if self.truecolor {
            Color::Rgb(r, g, b)
        } else {
            to_256(r, g, b)
        }
    }

    pub fn bg(&self) -> Color {
        self.pick(|p| p.bg, Color::Reset)
    }
    pub fn panel(&self) -> Color {
        self.pick(|p| p.panel, Color::Reset)
    }
    /// A selected row. The terminal's own colours have no shade safe under every text colour, so
    /// there the row marker alone shows it.
    pub fn raised(&self) -> Color {
        self.pick(|p| p.raised, Color::Reset)
    }
    pub fn border(&self) -> Color {
        self.pick(|p| p.border, Color::DarkGray)
    }
    pub fn text(&self) -> Color {
        self.pick(|p| p.text, Color::Reset)
    }
    pub fn dim(&self) -> Color {
        self.pick(|p| p.dim, Color::Gray)
    }
    pub fn faint(&self) -> Color {
        self.pick(|p| p.faint, Color::DarkGray)
    }
    /// The track of an empty bar.
    pub fn track(&self) -> Color {
        self.pick(|p| p.track, Color::DarkGray)
    }
    pub fn accent(&self) -> Color {
        self.pick(|p| p.accent, Color::Cyan)
    }
    pub fn ok(&self) -> Color {
        self.pick(|p| p.ok, Color::Green)
    }
    pub fn warn(&self) -> Color {
        self.pick(|p| p.warn, Color::Yellow)
    }
    pub fn bad(&self) -> Color {
        self.pick(|p| p.bad, Color::Red)
    }
    pub fn info(&self) -> Color {
        self.pick(|p| p.info, Color::Blue)
    }

    /// Green below 70 %, amber below 90 %, red above.
    pub fn severity(&self, pct: f64) -> Color {
        if pct < 70.0 {
            self.ok()
        } else if pct < 90.0 {
            self.warn()
        } else {
            self.bad()
        }
    }

    pub fn base(&self) -> Style {
        Style::default().fg(self.text()).bg(self.bg())
    }
    pub fn s(&self, c: Color) -> Style {
        Style::default().fg(c)
    }
    pub fn s_text(&self) -> Style {
        self.s(self.text())
    }
    pub fn s_dim(&self) -> Style {
        self.s(self.dim())
    }
    pub fn s_faint(&self) -> Style {
        self.s(self.faint())
    }
    pub fn s_accent(&self) -> Style {
        self.s(self.accent())
    }
    pub fn s_bold(&self) -> Style {
        self.s_text().add_modifier(Modifier::BOLD)
    }
}

/// The nearest xterm-256 colour for an RGB triple. Greys map onto the 24-step grey ramp, which
/// is closer than the cube.
fn to_256(r: u8, g: u8, b: u8) -> Color {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    if max - min < 12 {
        let v = (u16::from(r) + u16::from(g) + u16::from(b)) / 3;
        if v < 8 {
            return Color::Indexed(16);
        }
        if v > 238 {
            return Color::Indexed(231);
        }
        return Color::Indexed(232 + u8::try_from(((v - 8) / 10).min(23)).unwrap_or(23));
    }
    let c = |v: u8| -> u8 {
        if v < 48 {
            0
        } else if v < 115 {
            1
        } else {
            u8::try_from(((u16::from(v) - 35) / 40).min(5)).unwrap_or(5)
        }
    };
    Color::Indexed(16 + 36 * c(r) + 6 * c(g) + c(b))
}

pub(crate) const DOT: &str = "●";
pub(crate) const RING: &str = "○";
pub(crate) const CHECK: &str = "✓";
pub(crate) const CROSS: &str = "✗";
pub(crate) const WARN: &str = "▲";
pub(crate) const BAR_FULL: &str = "━";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_is_found_by_its_name() {
        for s in Scheme::ALL {
            assert_eq!(Scheme::named(s.name()), Some(s));
        }
        assert_eq!(Scheme::named("pink"), None);
    }

    #[test]
    fn the_terminal_theme_uses_only_the_terminals_own_colours() {
        let t = Theme::exact(Scheme::Terminal);
        for c in [
            t.bg(),
            t.panel(),
            t.raised(),
            t.border(),
            t.text(),
            t.dim(),
            t.faint(),
            t.track(),
            t.accent(),
            t.ok(),
            t.warn(),
            t.bad(),
            t.info(),
        ] {
            assert!(!matches!(c, Color::Rgb(..) | Color::Indexed(_)), "{c:?}");
        }
    }

    #[test]
    fn greyscale_has_no_hue_and_fuller_reads_louder() {
        let t = Theme::exact(Scheme::Grey);
        for c in [t.accent(), t.ok(), t.warn(), t.bad(), t.info(), t.text()] {
            match c {
                Color::Rgb(r, g, b) => assert!(r == g && g == b, "{c:?}"),
                other => panic!("{other:?}"),
            }
        }
        let v = |c: Color| match c {
            Color::Rgb(r, _, _) => r,
            _ => 0,
        };
        assert!(v(t.severity(10.0)) < v(t.severity(80.0)));
        assert!(v(t.severity(80.0)) < v(t.severity(95.0)));
    }

    #[test]
    fn greys_use_the_grey_ramp_and_colours_use_the_cube() {
        assert!(matches!(to_256(128, 128, 128), Color::Indexed(232..=255)));
        assert_eq!(to_256(0, 0, 0), Color::Indexed(16));
        assert_eq!(to_256(255, 0, 0), Color::Indexed(196));
    }
}
