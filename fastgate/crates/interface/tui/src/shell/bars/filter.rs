//! The filter line under the title, the same on every page: the days the page counts, the
//! project it shows, and whether it shows temporary projects and narrowed runs, each choice a chip that a click or its
//! key picks. The tabs in a title are chips too. Drawing and the mouse both ask
//! [`chips`], so they never disagree.

use crate::app::App;
use crate::app::trail::{HERE, against, export_name};
use crate::fmt::{self, cells as fmt_cells};
use crate::model::look::{Days, Tab};
use crate::model::study::View;
use crate::model::totals::Window;
use crate::pages::Page;
use crate::theme::{Role, Theme};
use fastgate_status::Part;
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
    /// Shows or hides the projects in temporary folders.
    Temporary,
    /// Shows or hides the runs given `--filter` or `--case`.
    Narrowed,
    /// A tab of the page's title, by its place among them.
    Tab(usize),
    /// Opens the list of exports.
    Source,
    /// Opens the list of versions to compare.
    Against,
}

/// One piece of the line: a chip, or words that only say something.
struct Piece {
    text: String,
    style: Style,
    chip: Option<Chip>,
}

/// The days the page can count, in the order `t` goes through them. Empty: it has none.
pub(crate) fn days_of(app: &App) -> &'static [Days] {
    match app.page {
        Page::Analytics if app.scope.study.compares().is_some() => &[],
        Page::Activity | Page::Analytics => &[Days::Today, Days::Week, Days::Month, Days::Kept],
        page if page.has_range() => &[Days::Today, Days::Week, Days::Month],
        _ => &[],
    }
}

/// The days the page counts now.
pub(crate) fn days_now(app: &App) -> Days {
    match app.page {
        Page::Activity | Page::Analytics => app.scope.look.days,
        _ => Days::of(app.scope.range),
    }
}

/// How a chip looks: a tab of the page, or a choice of the filter line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Tab,
    Choice,
}

fn chip(t: &Theme, text: &str, on: bool, (chip, look): (Chip, Look)) -> Piece {
    let style = match look {
        Look::Tab => t.tab(on),
        Look::Choice => t.chip(on),
    };
    // Without colour, brackets in place of the padding mark the one in use.
    let text = match on && t.is_plain() {
        true => format!("[{text}]"),
        false => format!(" {text} "),
    };
    Piece {
        text,
        style,
        chip: Some(chip),
    }
}

/// Chips with an empty cell between two, so each reads apart from the next.
fn apart(chips: impl Iterator<Item = Piece>) -> Vec<Piece> {
    let mut line = Vec::new();
    for (at, piece) in chips.enumerate() {
        if at > 0 {
            line.push(gap(1));
        }
        line.push(piece);
    }
    line
}

fn gap(cells: usize) -> Piece {
    Piece {
        text: " ".repeat(cells),
        style: Style::new(),
        chip: None,
    }
}

/// The letter that steps through the chips after it, in the accent.
fn key(t: &Theme, letter: &str) -> [Piece; 2] {
    let style = t.style(Role::Accent).add_modifier(Modifier::BOLD);
    [
        Piece {
            text: letter.to_owned(),
            style,
            chip: None,
        },
        gap(1),
    ]
}

fn words(t: &Theme, role: Role, text: &str) -> Piece {
    Piece {
        text: text.to_owned(),
        style: t.style(role),
        chip: None,
    }
}

/// Whether the page has a filter line. A page without one starts in its row.
pub(crate) fn has_line(page: Page) -> bool {
    !page.is_setup() && !page.is_soon()
}

/// Whether the page counts runs, so hiding the narrowed ones changes it. Analytics and Improve
/// count every run, because their numbers are those of a command that does.
pub(crate) fn counts_runs(page: Page) -> bool {
    has_line(page)
        && !matches!(
            page,
            Page::Vulnerabilities | Page::Analytics | Page::Improve
        )
}

/// What hiding narrowed runs leaves out on `page`, for `?`. `None` on a page that has no runs.
pub(crate) fn narrowed_says(page: Page) -> Option<&'static str> {
    if matches!(page, Page::Analytics | Page::Improve) {
        return Some("This page counts every run, narrowed ones too, as its command does.");
    }
    counts_runs(page).then_some(())?;
    Some(match page {
        Page::Now => {
            "n hides the runs given --filter or --case that ended today, and their part of the \
             sums. What runs now is always shown."
        }
        Page::Runs => {
            "n hides the runs given --filter or --case: their rows and their part of the sums."
        }
        Page::Errors => {
            "n hides the runs given --filter or --case from the sums. A failure one of them met \
             still stands in the list, because it is still a failure."
        }
        Page::Speed => {
            "n hides the runs given --filter or --case from the runs and time counted. A usual \
             time counts full runs only either way."
        }
        Page::Disk => "n hides what the runs given --filter or --case wrote from the day sums.",
        Page::Activity => {
            "n hides the runs given --filter or --case from every chart and sum. Shown, each \
             starter's numbers count every run, else full runs only."
        }
        _ => "n hides the runs given --filter or --case.",
    })
}

/// Whether the projects in temporary folders can be hidden on the page. Analytics counts them, as
/// its command does, and says what they took.
fn hides_temporary(page: Page) -> bool {
    has_line(page) && page != Page::Analytics
}

/// What hiding temporary projects leaves out on `page`, for `?`.
pub(crate) fn temporary_says(page: Page) -> Option<&'static str> {
    hides_temporary(page).then_some(())?;
    Some(match page {
        Page::Now => {
            "P hides the projects whose every folder is a temporary one, such as a trial's or a \
             test's. A run of theirs that is active now stays, because it uses the machine."
        }
        Page::Disk => {
            "P hides the projects whose every folder is a temporary one, such as a trial's or a \
             test's. What the drives hold and what fastgate keeps count them either way."
        }
        Page::Activity => {
            "P hides the projects whose every folder is a temporary one, such as a trial's or a \
             test's. The numbers of each starter count them either way."
        }
        _ => {
            "P hides the projects whose every folder is a temporary one, such as a trial's or a \
             test's. The project of the folder in view always stays. Global can remove them."
        }
    })
}

/// The pieces of the filter line, left to right, with the shorter words where the longer ones
/// have no `room`.
fn pieces(app: &App, room: u16) -> Vec<Piece> {
    let long = pieces_in(app, false);
    let cells: usize = long.iter().map(|p| fmt_cells(&p.text)).sum();
    match cells < usize::from(room) {
        true => long,
        false => pieces_in(app, true),
    }
}

fn pieces_in(app: &App, short: bool) -> Vec<Piece> {
    let t = &app.theme;
    let mut line = Vec::new();
    let days = days_of(app);
    if app.page == Page::Analytics && app.scope.study.export.is_some() {
        // First, so no narrow terminal leaves out that these are the runs of another machine.
        line.extend(source(app, short));
        line.push(gap(4));
    }
    match app.page {
        page if !has_line(page) => return line,
        Page::Now => line.push(words(t, Role::Dim, "Right now")),
        Page::Improve => line.push(words(t, Role::Dim, "The last 7 days, always")),
        Page::Vulnerabilities => line.push(words(t, Role::Dim, "By the lists as they are now")),
        Page::Analytics if days.is_empty() => line.push(words(t, Role::Dim, "Every kept run")),
        _ => {
            line.extend(key(t, "t"));
            let now = days_now(app);
            let look = |d: &Days| (Chip::Days(*d), Look::Choice);
            line.extend(apart(
                days.iter().map(|d| chip(t, d.short(), *d == now, look(d))),
            ));
        }
    }
    line.push(gap(4));
    line.extend(key(t, "p"));
    let of = app.scope.project_on(app.page);
    let project = match (of, app.cx()) {
        (Some(id), Some(cx)) => format!("only {} ▾", cx.facts.names.project(id)),
        _ => "all projects ▾".to_owned(),
    };
    line.push(chip(
        t,
        &project,
        of.is_some(),
        (Chip::Project, Look::Choice),
    ));
    if app.page == Page::Analytics {
        line.extend(studied(app, short));
        return line;
    }
    if let Some(temporary) = temporary(app, short) {
        line.push(gap(2));
        line.extend(key(t, "P"));
        line.push(temporary);
    }
    if counts_runs(app.page) {
        line.push(gap(2));
        line.extend(key(t, "n"));
        line.push(narrowed(app));
    }
    line
}

/// Analytics' own choices: on Compare what it holds with what, and whose runs it reads. An export
/// in view stands first in the line.
fn studied(app: &App, short: bool) -> Vec<Piece> {
    let study = &app.scope.study;
    let mut line = Vec::new();
    if study.view == View::Compare {
        let with = match &study.versions {
            Some((before, after)) => against(before, after),
            None if short => "the days before".to_owned(),
            None => format!("against {}", days_now(app).before_name()),
        };
        line.push(gap(2));
        let on = study.versions.is_some();
        line.extend(choice(&app.theme, "w", &with, (on, Chip::Against)));
    }
    if study.export.is_none() {
        line.push(gap(2));
        line.extend(source(app, short));
    }
    line
}

/// Whose runs Analytics reads: this machine's, or those of an export.
fn source(app: &App, short: bool) -> Vec<Piece> {
    let export = app.scope.study.export.as_ref();
    let name = export.map(|export| export_name(&export.path));
    let name = match name {
        Some(name) if short => fmt::fit(&name, 16),
        name => name.unwrap_or_else(|| HERE.to_owned()),
    };
    choice(&app.theme, "e", &name, (export.is_some(), Chip::Source))
}

/// The key of a list, and the chip that says what is picked in it.
fn choice(t: &Theme, letter: &str, text: &str, (on, which): (bool, Chip)) -> Vec<Piece> {
    let chip = chip(t, &format!("{text} ▾"), on, (which, Look::Choice));
    key(t, letter).into_iter().chain([chip]).collect()
}

/// The days the page counts its runs in: Now today, Improve always a week, the rest their range.
fn counted(app: &App) -> Days {
    match app.page {
        Page::Now => Days::Today,
        Page::Improve => Days::Week,
        _ => days_now(app),
    }
}

/// The toggle of temporary projects, with how many it hides. `None` when there is none to hide, or
/// nothing was read yet.
fn temporary(app: &App, short: bool) -> Option<Piece> {
    let t = &app.theme;
    let cx = app.cx()?;
    let number = crate::fmt::number(cx.temporary() as u64);
    let (state, role) = match app.scope.temporary {
        true => ("shown", Role::Warn),
        false => ("hidden", Role::Dim),
    };
    let (text, role) = match (cx.temporary(), &cx.doc.temporary) {
        (0, Some(Part::Unknown { .. })) => ("temporary unknown".to_owned(), Role::Warn),
        (0, _) => return None,
        _ if short => (format!("{number} {state}"), role),
        _ => (format!("{number} temporary {state}"), role),
    };
    Some(Piece {
        text: format!(" {text} "),
        style: t.chip(false).patch(t.style(role)),
        chip: Some(Chip::Temporary),
    })
}

/// The narrowed toggle: in the warning colour while narrowed runs are shown, dim while they are
/// hidden, then with how many it hides in the page's days, so none vanish without a word. The
/// words say the state without colour too.
fn narrowed(app: &App) -> Piece {
    let t = &app.theme;
    let (text, role) = match (app.scope.narrowed, app.cx()) {
        (true, _) => ("narrowed shown".to_owned(), Role::Warn),
        (false, Some(cx)) => {
            let days = Window {
                from: 0,
                to: counted(app).count() - 1,
            };
            let text = match crate::model::runs::narrowed_in(&cx, days) {
                Some(0) => "narrowed none hidden".to_owned(),
                Some(n) => format!("narrowed {} hidden", crate::fmt::number(n)),
                None => "narrowed hidden".to_owned(),
            };
            (text, Role::Dim)
        }
        (false, None) => ("narrowed hidden".to_owned(), Role::Dim),
    };
    Piece {
        text: format!(" {text} "),
        style: t.chip(false).patch(t.style(role)),
        chip: Some(Chip::Narrowed),
    }
}

/// The names of the page's tabs, and the place of the open one. `None` on a page without tabs.
pub(crate) fn tabs_of(app: &App) -> Option<(Vec<&'static str>, usize)> {
    let place = |at: Option<usize>| at.unwrap_or(0);
    Some(match app.page {
        Page::Activity => (
            Tab::ALL.iter().map(|tab| tab.name()).collect(),
            place(Tab::ALL.iter().position(|tab| *tab == app.scope.look.tab)),
        ),
        Page::Analytics => (
            View::ALL.iter().map(|view| view.name()).collect(),
            place(
                View::ALL
                    .iter()
                    .position(|view| *view == app.scope.study.view),
            ),
        ),
        _ => return None,
    })
}

/// The page's tabs as chips, for the title line. They stand as far in as the key letter sets the
/// days in, so the first tab starts over the first day.
pub(crate) fn tab_pieces(app: &App) -> Vec<(String, Style, Option<Chip>)> {
    let t = &app.theme;
    let Some((names, open)) = tabs_of(app) else {
        return Vec::new();
    };
    let tabs = (names.iter().enumerate())
        .map(|(at, name)| chip(t, name, at == open, (Chip::Tab(at), Look::Tab)));
    let indent: usize = key(t, "t").iter().map(|p| fmt_cells(&p.text)).sum();
    std::iter::once(gap(indent))
        .chain(apart(tabs))
        .map(|p| (p.text, p.style, p.chip))
        .collect()
}

/// Each chip of the filter line in `row` with the cells it takes.
pub(crate) fn chips(app: &App, row: Rect) -> Vec<(Rect, Chip)> {
    place(pieces(app, row.width), row)
        .into_iter()
        .filter_map(|(area, piece)| Some((area, piece.chip?)))
        .collect()
}

/// The pieces from the row's left, one cell in, as far as they fit. A key's letter never stands
/// without the chip it is for.
fn place(pieces: Vec<Piece>, row: Rect) -> Vec<(Rect, Piece)> {
    let mut x = row.x + 1;
    let mut placed = Vec::new();
    for piece in pieces {
        let width = u16::try_from(fmt_cells(&piece.text)).unwrap_or(u16::MAX);
        if x + width > row.right() {
            let last = placed
                .iter()
                .rposition(|(_, p): &(Rect, Piece)| p.chip.is_some());
            placed.truncate(last.map_or(placed.len(), |last| last + 1));
            break;
        }
        placed.push((Rect::new(x, row.y, width, 1), piece));
        x += width;
    }
    placed
}

pub(crate) fn draw(app: &App, buf: &mut Buffer, row: Rect) {
    for (area, piece) in place(pieces(app, row.width), row) {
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
    found(chips(app, row), at)
}

/// Each tab of the page's title in `row` with the cells it takes. None on a page without tabs.
pub(crate) fn tab_chips(app: &App, row: Rect) -> Vec<(Rect, Chip)> {
    let pieces = tab_pieces(app)
        .into_iter()
        .map(|(text, style, chip)| Piece { text, style, chip })
        .collect();
    place(pieces, row)
        .into_iter()
        .filter_map(|(area, piece)| Some((area, piece.chip?)))
        .collect()
}

/// The tab of the page's title at `at`.
pub(crate) fn tab_at(app: &App, row: Rect, at: Position) -> Option<Chip> {
    found(tab_chips(app, row), at)
}

fn found(chips: Vec<(Rect, Chip)>, at: Position) -> Option<Chip> {
    chips
        .into_iter()
        .find(|(area, _)| area.contains(at))
        .map(|(_, chip)| chip)
}
