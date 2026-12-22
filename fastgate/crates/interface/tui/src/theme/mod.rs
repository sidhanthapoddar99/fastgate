//! Colours. A theme gives each role its colour: three weights of text, one accent, three signs,
//! one colour for measures and four for the parts of a run. `terminal` uses the terminal's own 16
//! colours instead, so it follows the terminal's theme. A terminal without 24-bit colour gets the
//! nearest entries of the 256-colour table, and one that asks for no colour gets none.

mod cube;
mod palettes;
mod phase;
mod scheme;
mod steps;
#[cfg(test)]
mod tests;

use palettes::{Palette, Rgb, Shade};
pub(crate) use phase::{Activity, Phase};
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
    /// What goes on now: a run and its bar.
    Info,
}

/// How much of its light a cell behind an open box keeps, in percent.
const LEFT: u8 = 30;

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
    /// The terminal's font has signs beyond the ones that draw boxes and bars.
    signs: bool,
}

/// Whether this is the system's own console or a terminal that says it can do nothing. It has no
/// clipboard, and a font of a few hundred signs.
pub(crate) fn is_console(term: &str) -> bool {
    matches!(term, "linux" | "dumb")
}

impl Theme {
    /// The scheme for the full-screen view: 24-bit colour when the terminal says it can, and no
    /// colour when `NO_COLOR` is set and not empty.
    pub fn detect(scheme: Scheme) -> Self {
        let (term, colorterm) = fastgate_base::env::display_term();
        let depth = match std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            true => Depth::Plain,
            false => depth(&colorterm.to_lowercase()),
        };
        Self {
            scheme,
            depth,
            signs: !is_console(term),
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
        Self {
            scheme,
            depth,
            signs: !is_console(term),
        }
    }

    /// The scheme in 24-bit colour, for tests that must not depend on the terminal.
    pub fn exact(scheme: Scheme) -> Self {
        Self {
            scheme,
            depth: Depth::True,
            signs: true,
        }
    }

    /// No colour at all. The open page and the selected row still show by brackets and bold.
    #[cfg(test)]
    pub(crate) fn plain(scheme: Scheme) -> Self {
        Self {
            scheme,
            depth: Depth::Plain,
            signs: true,
        }
    }

    /// The same for the system's console, whose font lacks most signs.
    #[cfg(test)]
    pub(crate) fn on_console(self) -> Self {
        Self {
            signs: false,
            ..self
        }
    }

    pub(crate) fn is_plain(&self) -> bool {
        self.depth == Depth::Plain
    }

    pub(crate) fn has_signs(&self) -> bool {
        self.signs
    }

    /// The sign of a bar that lies along a line. With colour it fills the lower three quarters of
    /// a cell, so bars on lines one under the other stay apart; without colour it is the whole
    /// cell, as the other fills are.
    pub(crate) fn bar(&self) -> &'static str {
        if self.is_plain() { "█" } else { "▆" }
    }

    /// A part of a run along a line. With colour, the colour tells the parts apart and each is a
    /// bar; without colour, each part has its own fill.
    pub(crate) fn fill(&self, phase: Phase) -> &'static str {
        if self.is_plain() {
            phase.glyph()
        } else {
            self.bar()
        }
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
            Scheme::Onyx => &palettes::ONYX,
            Scheme::Abyss => &palettes::ABYSS,
            Scheme::Ember => &palettes::EMBER,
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
        self.pick(|p| p.info, Color::LightBlue)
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
            // Not the accent's cyan, so fastgate's part and the rest differ in 16 colours too.
            Role::Measure => self.shade(self.palette().measure, Color::Gray),
            Role::Info => self.info(),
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
        self.activity(phase.activity())
    }

    fn activity(&self, activity: Activity) -> Style {
        let ansi = [
            Color::DarkGray,
            Color::Magenta,
            Color::LightMagenta,
            Color::LightBlue,
        ][activity.place()];
        Style::new().fg(self.shade(self.palette().parts[activity.place()], ansi))
    }

    /// The sign of an activity as the bars draw it: its colour, or without colour the fill of
    /// each part that counts under it.
    pub(crate) fn swatch(&self, activity: Activity) -> Span<'static> {
        let fills: String = match self.is_plain() {
            true => activity.phases().map(Phase::glyph).collect(),
            false => self.bar().to_owned(),
        };
        Span::styled(fills, self.activity(activity))
    }

    /// The end of a bar past its limit: bold amber marks, which say it without colour too.
    pub(crate) fn past(&self) -> Style {
        self.style(Role::Warn).add_modifier(Modifier::BOLD)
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

    /// A text under the mouse that a click takes: on the ground of the selected row, or underlined
    /// where no ground is safe.
    pub(crate) fn hovered(&self) -> Style {
        if self.is_plain() || self.is_own() {
            Style::new().add_modifier(Modifier::UNDERLINED)
        } else {
            self.selected()
        }
    }

    /// The style of a cell behind an open box: its own colours with most of their light gone, as
    /// under a dark sheet, so the box alone is bright. The terminal's own colours cannot be mixed,
    /// so there every cell takes the dark grey, and without colour the dim modifier says it.
    pub(crate) fn behind(&self, style: Style) -> Style {
        let flat = style.remove_modifier(Modifier::BOLD);
        if self.is_plain() {
            return flat.add_modifier(Modifier::DIM);
        }
        if self.is_own() {
            let flat = flat.remove_modifier(Modifier::REVERSED);
            return flat.fg(Color::DarkGray).add_modifier(Modifier::DIM);
        }
        let dark = |colour: Color| match colour {
            Color::Rgb(r, g, b) => {
                let (r, g, b) = cube::darker((r, g, b), LEFT);
                Color::Rgb(r, g, b)
            }
            Color::Indexed(at) => {
                Color::Indexed(cube::nearest(cube::darker(cube::colour(at), LEFT)))
            }
            own => own,
        };
        Style {
            fg: style.fg.map(dark),
            bg: style.bg.map(dark),
            ..flat
        }
    }

    /// A tab: the open one filled with the accent and its text in the ground's colour, the others
    /// on the raised ground, so each reads as a tab. On the terminal's own colours the open one is
    /// the accent reversed and the others dim; without colour the open one is bold, and the
    /// caller marks it with brackets.
    pub(crate) fn tab(&self, open: bool) -> Style {
        let bold = Modifier::BOLD;
        match (open, self.is_plain(), self.is_own()) {
            (true, true, _) => Style::new().add_modifier(bold),
            (true, _, true) => Style::new()
                .fg(self.accent())
                .add_modifier(bold | Modifier::REVERSED),
            (true, ..) => Style::new()
                .fg(self.bg())
                .bg(self.accent())
                .add_modifier(bold),
            (false, false, false) => self.style(Role::Dim).patch(self.selected()),
            (false, ..) => self.style(Role::Dim),
        }
    }

    /// A choice of the filter line: each on the raised ground, the one in use bold in the accent.
    /// On the terminal's own colours and without colour, the one in use is bold and underlined,
    /// and the caller marks it with brackets too.
    pub(crate) fn chip(&self, on: bool) -> Style {
        let ground = self.selected();
        match (on, self.is_plain() || self.is_own()) {
            (true, true) => Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            (true, false) => ground
                .patch(self.style(Role::Accent))
                .add_modifier(Modifier::BOLD),
            (false, true) => self.style(Role::Dim),
            (false, false) => ground.patch(self.style(Role::Dim)),
        }
    }

    /// Inside a box and the side menu. Without colour, and on the terminal's own colours, the
    /// terminal's ground, because no shade of it is safe.
    pub(crate) fn panel(&self) -> Style {
        match self.is_plain() || self.is_own() {
            true => Style::new(),
            false => Style::new().bg(self.shade(self.palette().panel, Color::Reset)),
        }
    }

    /// The edge of a box: the accent for the box that has the keys.
    pub(crate) fn edge(&self, focused: bool) -> Style {
        let colour = match focused {
            true => self.accent(),
            false => self.shade(self.palette().border, Color::DarkGray),
        };
        Style::new().fg(colour)
    }

    /// The empty part of a thin bar: darker than any word, so a bar never reads as text.
    pub(crate) fn track(&self) -> Style {
        self.edge(false)
    }

    /// fastgate's own part of the machine, in charts and bars: the accent, the colour of its name.
    pub(crate) fn own(&self) -> Style {
        self.style(Role::Accent)
    }

    /// The colour an agent has in every program that shows it, so Claude Code is the same orange
    /// here as elsewhere. `None` for a person, a script, CI and an agent without one.
    pub(crate) fn agent(&self, name: &str) -> Option<Style> {
        let (rgb, ansi) = match name {
            "Claude Code" => ((217, 119, 87), Color::LightRed),
            "Codex" => ((16, 163, 127), Color::Green),
            "Antigravity" => ((76, 141, 246), Color::Blue),
            "Grok" | "Grok Build" => ((176, 184, 201), Color::Gray),
            _ => return None,
        };
        Some(self.fixed(rgb, ansi))
    }

    /// The colour of a project by its ID, never its short name, so it is the same wherever it
    /// shows and on every run. The hues stay away from green, red and amber, which say how a run
    /// went.
    pub(crate) fn project(&self, name: &str) -> Style {
        const HUES: [(Rgb, Color); 6] = [
            ((187, 154, 247), Color::Magenta),
            ((94, 196, 182), Color::Cyan),
            ((240, 140, 200), Color::LightMagenta),
            ((125, 207, 255), Color::LightCyan),
            ((205, 180, 140), Color::LightBlue),
            ((170, 180, 230), Color::Gray),
        ];
        // FNV-1a, so a name keeps its colour from one start to the next.
        let hash = name.bytes().fold(0x811c_9dc5_u32, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
        });
        let (rgb, ansi) = HUES[hash as usize % HUES.len()];
        self.fixed(rgb, ansi)
    }

    /// A hue that is the same in every theme. Greyscale keeps its brightness and drops its hue.
    fn fixed(&self, (r, g, b): Rgb, ansi: Color) -> Style {
        let rgb = match self.scheme {
            Scheme::Grey => {
                let v = (u32::from(r) * 30 + u32::from(g) * 59 + u32::from(b) * 11) / 100;
                let v = u8::try_from(v.clamp(120, 230)).unwrap_or(200);
                (v, v, v)
            }
            _ => (r, g, b),
        };
        Style::new().fg(self.shade(Shade(rgb, cube::nearest(rgb)), ansi))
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
