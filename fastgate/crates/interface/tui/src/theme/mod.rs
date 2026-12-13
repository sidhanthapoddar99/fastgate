//! Colours. A theme gives each role its colour: three weights of text, one accent, three signs,
//! one colour for measures and five for the parts of a run. `terminal` uses the terminal's own 16
//! colours instead, so it follows the terminal's theme. A terminal without 24-bit colour gets the
//! nearest entries of the 256-colour table, and one that asks for no colour gets none.

mod cube;
mod palettes;
mod phase;
mod scheme;
#[cfg(test)]
mod tests;

use palettes::{Palette, Rgb, Shade};
pub(crate) use phase::Phase;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
pub use scheme::Scheme;

/// What a piece of text means. Its colour only repeats what a sign or a word already says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Text,
    /// Labels, heads, units and `unknown`.
    Dim,
    /// The open page and the mark of the selected row.
    Accent,
    Ok,
    Warn,
    Bad,
    /// One-value bars and charts.
    Measure,
}

/// How much colour the terminal takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Depth {
    True,
    Table,
    /// No colour at all. Bold is allowed.
    Plain,
}

/// A scheme as this terminal can draw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub scheme: Scheme,
    depth: Depth,
}

impl Theme {
    /// The scheme for the full-screen view: 24-bit colour when the terminal says it can, and no
    /// colour when `NO_COLOR` is set and not empty.
    pub fn detect(scheme: Scheme) -> Self {
        if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            return Self::plain(scheme);
        }
        let (_, colorterm) = fastgate_base::env::display_term();
        Self {
            scheme,
            depth: depth(&colorterm.to_lowercase()),
        }
    }

    /// The scheme for lines printed in the terminal's own screen: 24-bit colour when
    /// `COLORTERM` says so, the 256-colour table when `TERM` names it, and otherwise the
    /// terminal's own 16 colours, because a terminal that claims neither may draw an indexed
    /// colour as garbage.
    pub fn inline(scheme: Scheme) -> Self {
        let (term, colorterm) = fastgate_base::env::display_term();
        let depth = depth(&colorterm.to_lowercase());
        let scheme = if depth == Depth::True || term.to_lowercase().contains("256") {
            scheme
        } else {
            Scheme::Terminal
        };
        Self { scheme, depth }
    }

    /// The scheme in 24-bit colour, for tests that must not depend on the terminal.
    pub fn exact(scheme: Scheme) -> Self {
        Self {
            scheme,
            depth: Depth::True,
        }
    }

    /// No colour at all. The open page and the selected row still show by brackets and bold.
    pub(crate) fn plain(scheme: Scheme) -> Self {
        Self {
            scheme,
            depth: Depth::Plain,
        }
    }

    pub(crate) fn is_plain(&self) -> bool {
        self.depth == Depth::Plain
    }

    /// Another scheme on the same terminal.
    pub(crate) fn with(&self, scheme: Scheme) -> Self {
        Self { scheme, ..*self }
    }

    fn palette(&self) -> &'static Palette {
        match self.scheme {
            Scheme::Violet | Scheme::Terminal => &palettes::VIOLET,
            Scheme::Blue => &palettes::BLUE,
            Scheme::Green => &palettes::GREEN,
            Scheme::Dark => &palettes::DARK,
            Scheme::Grey => &palettes::GREY,
        }
    }

    /// The palette's colour, or `ansi` on the terminal's own colours.
    fn pick(&self, of: fn(&Palette) -> Rgb, ansi: Color) -> Color {
        let rgb = of(self.palette());
        self.shade(Shade(rgb, cube::nearest(rgb)), ansi)
    }

    fn shade(&self, Shade((r, g, b), table): Shade, ansi: Color) -> Color {
        match (self.depth, self.scheme) {
            (Depth::Plain, _) => Color::Reset,
            (_, Scheme::Terminal) => ansi,
            (Depth::True, _) => Color::Rgb(r, g, b),
            (Depth::Table, _) => Color::Indexed(table),
        }
    }

    fn bg(&self) -> Color {
        self.pick(|p| p.bg, Color::Reset)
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

    /// The whole screen: the theme's text on its background.
    pub(crate) fn base(&self) -> Style {
        Style::new().fg(self.text()).bg(self.bg())
    }

    pub(crate) fn style(&self, role: Role) -> Style {
        Style::new().fg(match role {
            Role::Text => self.text(),
            Role::Dim if self.is_own() => {
                // The terminal's grey is nearly white on a light background. Its own text
                // colour, dimmed, is readable on both.
                return Style::new().fg(Color::Reset).add_modifier(Modifier::DIM);
            }
            Role::Dim => self.dim(),
            Role::Accent => self.accent(),
            Role::Ok => self.ok(),
            Role::Warn => self.warn(),
            Role::Bad => self.bad(),
            // Plain blue can hardly be read on black.
            Role::Measure => self.shade(self.palette().measure, Color::Cyan),
        })
    }

    /// The answer, a heading or a key.
    pub(crate) fn bold(&self) -> Style {
        self.style(Role::Text).add_modifier(Modifier::BOLD)
    }

    /// The empty part of a bar. Never a word, because it is too faint to read.
    pub(crate) fn rail(&self) -> Style {
        Style::new().fg(self.faint())
    }

    pub(crate) fn phase(&self, phase: Phase) -> Style {
        let ansi = [
            Color::DarkGray,
            Color::Magenta,
            Color::Magenta,
            Color::LightMagenta,
            Color::DarkGray,
        ][phase.place()];
        Style::new().fg(self.shade(self.palette().phases[phase.place()], ansi))
    }

    /// The end of a bar past its limit: dark on amber. Without colour the marks alone say it.
    pub(crate) fn past(&self) -> Style {
        self.filled(self.warn())
    }

    /// The open page: dark on the accent, or bold in its brackets without colour.
    pub(crate) fn pill(&self) -> Style {
        self.filled(self.accent()).add_modifier(Modifier::BOLD)
    }

    fn filled(&self, behind: Color) -> Style {
        match (self.is_plain(), self.is_own()) {
            (true, _) => Style::new(),
            (_, true) => Style::new().fg(Color::Black).bg(behind),
            _ => Style::new().fg(self.bg()).bg(behind),
        }
    }

    /// Behind the selected row. The terminal's own colours have no shade that is safe under
    /// every text colour, so there the row is bold.
    pub(crate) fn selected(&self) -> Style {
        if self.is_plain() || self.is_own() {
            Style::new().add_modifier(Modifier::BOLD)
        } else {
            Style::new().bg(self.shade(self.palette().raised, Color::Reset))
        }
    }

    fn is_own(&self) -> bool {
        self.scheme == Scheme::Terminal && !self.is_plain()
    }

    pub(crate) fn span(&self, role: Role, text: impl Into<String>) -> Span<'static> {
        Span::styled(text.into(), self.style(role))
    }
}

fn depth(colorterm: &str) -> Depth {
    if colorterm.contains("truecolor") || colorterm.contains("24bit") {
        Depth::True
    } else {
        Depth::Table
    }
}
