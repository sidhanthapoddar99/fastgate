//! Settings: what fastgate can use on this machine with the command that turns each on, and the
//! colour theme. The view changes nothing itself: a capability names its command, and a theme is
//! saved by the same code `fastgate tui theme` runs.

use crate::app::App;
use crate::theme::{CHECK, CROSS, DOT, RING, Scheme, WARN};
use crate::widgets::{self, card};
use fastgate_status::Switch;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Row};

/// The rows are the themes; the capabilities above them are read, not chosen.
pub(super) fn rows(_: &App) -> usize {
    Scheme::ALL.len()
}

/// The theme on row `at`.
pub(crate) fn theme_at(_: &App, at: usize) -> Option<Scheme> {
    Scheme::ALL.get(at).copied()
}

pub(super) fn draw(f: &mut Frame, area: Rect, app: &App) {
    let Some(s) = &app.status else { return };
    let t = &app.theme;
    // The theme list keeps its full height, so Enter never saves a theme nobody can see; the
    // capabilities take what is left.
    let themes_h = u16::try_from(Scheme::ALL.len() + 3).unwrap_or(9);
    let caps_h = u16::try_from(s.capabilities.len() * 3 + 2).unwrap_or(14);
    let [caps, themes] =
        Layout::vertical([Constraint::Max(caps_h), Constraint::Length(themes_h)]).areas(area);
    let inner = card(f, caps, "What fastgate can use here", t);
    let lines = capability_lines(s, app);
    widgets::text(f, inner, lines);
    let inner = card(f, themes, "Colour theme", t);
    let rows: Vec<Row> = Scheme::ALL
        .iter()
        .map(|scheme| {
            let current = *scheme == t.scheme;
            Row::new(vec![
                Cell::from(Span::styled(
                    if current { DOT } else { RING },
                    t.s(if current { t.accent() } else { t.faint() }),
                )),
                Cell::from(scheme.name()),
                Cell::from(Span::styled(scheme.blurb(), t.s_dim())),
            ])
        })
        .collect();
    widgets::table(
        f,
        inner,
        &["", "theme", ""],
        &[
            Constraint::Length(1),
            Constraint::Length(10),
            Constraint::Fill(1),
        ],
        rows,
        Some(app.selected()),
        t,
    );
}

/// Each capability: on, off or unknown, what it means, and the command that turns it on.
fn capability_lines(s: &fastgate_status::Status, app: &App) -> Vec<Line<'static>> {
    let t = &app.theme;
    if s.capabilities.is_empty() {
        return vec![Line::styled("not read yet", t.s_dim())];
    }
    let mut lines = Vec::new();
    for c in &s.capabilities {
        let (glyph, color, word) = match c.state {
            Switch::On => (CHECK, t.ok(), "on"),
            Switch::Off => (CROSS, t.warn(), "off"),
            Switch::Unknown => (WARN, t.faint(), "unknown"),
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{glyph} "), t.s(color)),
            Span::styled(format!("{:<34}", c.title), t.s_text()),
            Span::styled(word, t.s(color)),
        ]));
        lines.push(Line::styled(format!("  {}", c.detail), t.s_dim()));
        lines.push(match &c.enable {
            Some(command) => Line::from(vec![
                Span::styled("  turn on: ", t.s_faint()),
                Span::styled(command.clone(), t.s_accent()),
            ]),
            None => Line::default(),
        });
    }
    lines
}
