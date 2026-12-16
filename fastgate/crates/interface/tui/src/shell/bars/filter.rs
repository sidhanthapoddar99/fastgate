//! The filter line under the title, the same on every page: the days the page counts and the
//! project it shows, each choice a chip that a click or its key picks. On Analytics the title's
//! tabs are chips too. Drawing and the mouse both ask [`chips`], so they never disagree.

use crate::app::App;
use crate::fmt::cells as fmt_cells;
use crate::model::look::{Days, Tab};
use crate::pages::Page;
use crate::theme::{Role, Theme};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

/// What a click on a chip asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Chip {
    Days(Days),
    /// Opens the list of projects.
    Project,
    Tab(Tab),
}

/// One piece of the line: a chip, or words that only say something.
struct Piece {
    text: String,
    style: Style,
    chip: Option<Chip>,
}

/// The days each page can count, in the order `t` goes through them. Empty: the page has none.
pub(crate) fn days_of(page: Page) -> &'static [Days] {
    match page {
        Page::Analytics => &[Days::Today, Days::Week, Days::Month, Days::Kept],
        page if page.has_range() => &[Days::Today, Days::Week, Days::Month],
        _ => &[],
    }
}

/// The days the page counts now.
pub(crate) fn days_now(app: &App) -> Days {
    match app.page {
        Page::Analytics => app.scope.look.days,
        _ => Days::of(app.scope.range),
    }
}

fn chip(t: &Theme, text: &str, on: bool, chip: Chip) -> Piece {
    let style = match on {
        // Bold and underlined as well, so it shows without colour.
        true => t
            .selected()
            .patch(t.bold())
            .add_modifier(Modifier::UNDERLINED),
        false => t.style(Role::Dim),
    };
    Piece {
        text: format!(" {text} "),
        style,
        chip: Some(chip),
    }
}

fn words(t: &Theme, role: Role, text: &str) -> Piece {
    Piece {
        text: text.to_owned(),
        style: t.style(role),
        chip: None,
    }
}

/// The pieces of the filter line, left to right.
fn pieces(app: &App) -> Vec<Piece> {
    let t = &app.theme;
    let mut line = Vec::new();
    let days = days_of(app.page);
    match app.page {
        Page::Now => line.push(words(t, Role::Dim, "Right now")),
        Page::Improve => line.push(words(t, Role::Dim, "The last 7 days, always")),
        page if page.is_setup() => return line,
        Page::RemoteCi | Page::SlopGuard => return line,
        _ => {
            line.push(words(t, Role::Accent, "t "));
            let now = days_now(app);
            line.extend(
                days.iter()
                    .map(|d| chip(t, d.short(), *d == now, Chip::Days(*d))),
            );
        }
    }
    line.push(words(t, Role::Dim, "    "));
    line.push(words(t, Role::Accent, "p "));
    let project = match (&app.scope.project, app.cx()) {
        (Some(id), Some(cx)) => format!("only {} ▾", cx.facts.names.project(id)),
        _ => "all projects ▾".to_owned(),
    };
    line.push(chip(
        t,
        &project,
        app.scope.project.is_some(),
        Chip::Project,
    ));
    line
}

/// The tabs of Analytics as chips, for the title line.
pub(crate) fn tab_pieces(app: &App) -> Vec<(String, Style, Option<Chip>)> {
    let t = &app.theme;
    let open = app.scope.look.tab;
    Tab::ALL
        .iter()
        .map(|tab| chip(t, tab.name(), *tab == open, Chip::Tab(*tab)))
        .map(|p| (p.text, p.style, p.chip))
        .collect()
}

/// Each chip of the filter line in `row` with the cells it takes.
pub(crate) fn chips(app: &App, row: Rect) -> Vec<(Rect, Chip)> {
    place(pieces(app), row)
        .into_iter()
        .filter_map(|(area, piece)| Some((area, piece.chip?)))
        .collect()
}

/// The pieces from the row's left, one cell in, as far as they fit.
fn place(pieces: Vec<Piece>, row: Rect) -> Vec<(Rect, Piece)> {
    let mut x = row.x + 1;
    let mut placed = Vec::new();
    for piece in pieces {
        let width = u16::try_from(fmt_cells(&piece.text)).unwrap_or(u16::MAX);
        if x + width > row.right() {
            break;
        }
        placed.push((Rect::new(x, row.y, width, 1), piece));
        x += width;
    }
    placed
}

pub(crate) fn draw(app: &App, buf: &mut Buffer, row: Rect) {
    for (area, piece) in place(pieces(app), row) {
        buf.set_span(
            area.x,
            area.y,
            &Span::styled(piece.text, piece.style),
            area.width,
        );
    }
}

/// The chip of the filter line at `at`.
pub(crate) fn chip_at(app: &App, row: Rect, at: Position) -> Option<Chip> {
    chips(app, row)
        .into_iter()
        .find(|(area, _)| area.contains(at))
        .map(|(_, c)| c)
}

/// The tab chip of Analytics' title at `at`.
pub(crate) fn tab_at(app: &App, row: Rect, at: Position) -> Option<Chip> {
    if app.page != Page::Analytics {
        return None;
    }
    let pieces = tab_pieces(app)
        .into_iter()
        .map(|(text, style, chip)| Piece { text, style, chip })
        .collect();
    let placed = place(pieces, row);
    placed
        .into_iter()
        .find(|(area, _)| area.contains(at))
        .and_then(|(_, p)| p.chip)
}
