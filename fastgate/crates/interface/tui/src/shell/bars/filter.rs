//! The filter line under the title of a page that has something to choose: the way back to the
//! projects, the days the page counts, and whether full runs count alone, each choice a chip that
//! a click or its key picks. The tabs in a title are chips too. Drawing and the mouse both ask
//! [`chips`], so they never disagree.

use crate::app::App;
use crate::app::trail::{HERE, against, export_name};
use crate::fmt::{self, cells as fmt_cells};
use crate::model::look::{Days, Tab};
use crate::model::study::View;
use crate::pages::Page;
use crate::pages::quality::Tab as CodeTab;
use crate::theme::{Role, Theme};
use crate::widgets::tabs;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

/// What a click on a chip asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Chip {
    Days(Days),
    /// Back to the page's list of projects.
    Up,
    /// Opens the list of an export's projects.
    Project,
    /// Counts every run, or full runs alone, those without `--filter` and `--case`.
    EveryRun(bool),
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
        page if page.has_projects() && !app.scope.opened() => &[],
        Page::Analytics if app.scope.study.compares().is_some() => &[],
        Page::Activity | Page::Analytics | Page::CodeQuality => {
            &[Days::Today, Days::Week, Days::Month, Days::Kept]
        }
        page if page.has_range() => &[Days::Today, Days::Week, Days::Month],
        _ => &[],
    }
}

/// The days the page counts now.
pub(crate) fn days_now(app: &App) -> Days {
    match app.page {
        Page::Activity | Page::Analytics => app.scope.look.days,
        Page::CodeQuality => app.scope.code_days,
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
    Piece {
        text: tabs::worded(t, text, on),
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

/// Whether the page has a filter line. A page without one starts in its row: one that shows this
/// moment, a list of projects, which always counts 7 days, and the settings.
pub(crate) fn has_line(page: Page, opened: bool) -> bool {
    let none = page.is_setup() || page.is_soon() || page.shows_every_run();
    !none && (opened || !page.has_projects())
}

/// Whether the page lists projects now, where `P` shows the temporary ones.
pub(crate) fn lists_projects(app: &App) -> bool {
    app.cx().is_some_and(|cx| cx.lists_projects())
}

/// Whether the page counts runs, so leaving out the narrowed ones changes it. Analytics and
/// Improve count every run, because their numbers are those of a command that does.
pub(crate) fn counts_runs(page: Page) -> bool {
    page.leaves_out_narrowed()
}

/// What full runs are on `page`, and what counting them alone leaves out, for `?`. `None` on a
/// page that has no runs.
pub(crate) fn narrowed_says(page: Page) -> Option<&'static str> {
    if matches!(page, Page::Now | Page::Recent) {
        return Some("This page shows every run, also those given --filter or --case.");
    }
    if matches!(page, Page::Analytics | Page::Improve) {
        return Some(
            "This page counts every run, also those given --filter or --case, as its command does.",
        );
    }
    counts_runs(page).then_some(())?;
    Some(match page {
        Page::Runs => {
            "A full run was not given --filter or --case. Full runs count alone until n takes in \
             all runs: their rows and their part of the sums."
        }
        Page::Errors => {
            "A full run was not given --filter or --case. Full runs count alone until n takes in \
             all runs. A failure that a narrowed run met stands in the list either way, because \
             it is still a failure."
        }
        Page::Speed => {
            "A full run was not given --filter or --case. Full runs count alone until n takes in \
             all runs. A usual time counts full runs only either way."
        }
        Page::Disk => {
            "A full run was not given --filter or --case. The day sums count what full runs \
             wrote until n takes in all runs."
        }
        _ => {
            "A full run was not given --filter or --case. Full runs count alone in every chart \
             and sum until n takes in all runs."
        }
    })
}

/// What a list of projects leaves out, for `?`.
pub(crate) fn temporary_says(page: Page) -> Option<&'static str> {
    if page == Page::Recent {
        return Some(
            "The runs of projects whose every folder is a temporary one, such as a trial's or a \
             test's, are left out once they ended. The box says how many projects these are.",
        );
    }
    page.has_projects().then_some(
        "P shows the projects whose every folder is a temporary one, such as a trial's or a \
         test's, or hides them again. The project of the folder in view always stays. Global can \
         remove them.",
    )
}

/// The pieces of the filter line, left to right, with shorter words where the longer ones have no
/// `room`.
fn pieces(app: &App, room: u16) -> Vec<Piece> {
    let fits =
        |line: &[Piece]| line.iter().map(|p| fmt_cells(&p.text)).sum::<usize>() < room.into();
    let forms = [
        pieces_in(app, false, false),
        pieces_in(app, true, false),
        pieces_in(app, true, true),
    ];
    forms
        .into_iter()
        .find(|line| fits(line))
        .unwrap_or_else(|| pieces_in(app, true, true))
}

fn pieces_in(app: &App, short: bool, brief_days: bool) -> Vec<Piece> {
    let t = &app.theme;
    let mut line = Vec::new();
    if !has_line(app.page, app.scope.opened()) {
        return line;
    }
    let between = || gap(if short { 2 } else { 4 });
    let days = days_of(app);
    if app.has_projects_above() {
        let back = if short { "‹" } else { "‹ Projects" };
        line.push(chip(t, back, false, (Chip::Up, Look::Choice)));
        line.push(between());
    }
    if app.page == Page::Analytics && app.scope.study.export.is_some() {
        // First, so no narrow terminal leaves out that these are the runs of another machine.
        line.extend(source(app, short));
        line.push(between());
    }
    match app.page {
        Page::Improve => line.push(words(t, Role::Dim, "The last 7 days, always")),
        Page::Vulnerabilities => line.push(words(t, Role::Dim, "By the lists as they are now")),
        Page::Analytics if days.is_empty() => line.push(words(t, Role::Dim, "Every kept run")),
        _ => {
            line.extend(key(t, "t"));
            let now = days_now(app);
            let look = |d: &Days| (Chip::Days(*d), Look::Choice);
            let label = |d: &Days| match (app.page, d, brief_days) {
                (Page::CodeQuality, Days::Kept, true) => "365d",
                (Page::CodeQuality, Days::Kept, false) => "365 days",
                (_, _, true) => d.brief(),
                _ => d.short(),
            };
            line.extend(apart(
                days.iter().map(|d| chip(t, label(d), *d == now, look(d))),
            ));
        }
    }
    if app.page == Page::Analytics {
        line.extend(studied(app, short));
        return line;
    }
    if let Some(runs) = full_or_all(app, short).filter(|_| counts_runs(app.page)) {
        line.push(between());
        line.extend(runs);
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
            None if short => "before".to_owned(),
            None => format!("against {}", days_now(app).before_name()),
        };
        line.push(gap(2));
        let on = study.versions.is_some();
        line.extend(choice(&app.theme, "w", &with, (on, Chip::Against)));
    }
    match &study.export {
        None => {
            line.push(gap(2));
            line.extend(source(app, short));
        }
        Some(export) => {
            let of = export.project.as_ref();
            let name = of.map_or_else(
                || "all projects".to_owned(),
                |id| match app.cx() {
                    Some(cx) => format!("only {}", cx.facts.names.project(id)),
                    None => id.clone(),
                },
            );
            line.push(gap(2));
            line.extend(choice(
                &app.theme,
                "p",
                &name,
                (of.is_some(), Chip::Project),
            ));
        }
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

/// Whether full runs count alone or all runs do, with how many the first leaves out in the page's
/// days, so none go without a word. `None` where there is none to leave out.
fn full_or_all(app: &App, short: bool) -> Option<Vec<Piece>> {
    let t = &app.theme;
    let every = app.scope.narrowed;
    let left = left_out(app)?;
    let mut line: Vec<Piece> = key(t, "n").into();
    if short {
        let text = match every {
            true => "All runs".to_owned(),
            false => format!("Full, {left} out"),
        };
        line.push(chip(t, &text, true, (Chip::EveryRun(!every), Look::Choice)));
        return Some(line);
    }
    let chips = [("Full runs", false), ("All runs", true)];
    line.extend(apart(chips.into_iter().map(|(text, all)| {
        chip(t, text, every == all, (Chip::EveryRun(all), Look::Choice))
    })));
    if !every {
        line.push(gap(3));
        line.push(words(t, Role::Dim, &format!("{left} left out")));
    }
    Some(line)
}

/// How many narrowed runs the shown projects have in the page's days, those that counting full
/// runs alone leaves out. `None`: there is none, or it is not known.
pub(crate) fn left_out(app: &App) -> Option<String> {
    let cx = app.cx()?;
    let days = match app.page {
        Page::Activity if !cx.lists_projects() => app.scope.look.days,
        _ => Days::of(cx.range()),
    };
    let window = crate::model::totals::Window {
        from: 0,
        to: days.count() - 1,
    };
    let count = crate::model::runs::narrowed_in(&cx, window).filter(|n| *n > 0)?;
    Some(fmt::number(count))
}

/// The names of the page's tabs, and the place of the open one. `None` on a page without tabs, and
/// at a list of projects.
pub(crate) fn tabs_of(app: &App) -> Option<(Vec<&'static str>, usize)> {
    let place = |at: Option<usize>| at.unwrap_or(0);
    app.scope.opened().then_some(())?;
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
        Page::CodeQuality => (
            CodeTab::ALL.into_iter().map(CodeTab::name).collect(),
            place(
                CodeTab::ALL
                    .iter()
                    .position(|tab| *tab == app.scope.code_tab),
            ),
        ),
        _ => return None,
    })
}

/// The page's tabs as chips, for a title line of `width` cells. What is open stands before them,
/// with the page's name where there is room for both.
pub(crate) fn tab_pieces(app: &App, width: u16) -> Vec<(String, Style, Option<Chip>)> {
    let t = &app.theme;
    let Some((names, open)) = tabs_of(app) else {
        return Vec::new();
    };
    let tabs = (names.iter().enumerate())
        .map(|(at, name)| chip(t, name, at == open, (Chip::Tab(at), Look::Tab)));
    let tabs = apart(tabs);
    let taken: usize = tabs.iter().map(|p| fmt_cells(&p.text)).sum();
    let room = usize::from(width).saturating_sub(taken + 2);
    let mut line = Vec::new();
    if let Some(of) = super::in_project(app) {
        let bold = |text: &str| Piece {
            text: text.to_owned(),
            style: t.bold(),
            chip: None,
        };
        let (page, arrow, space) = (app.page.title(), " › ", 2);
        if fmt_cells(page) + fmt_cells(arrow) + fmt_cells(&of) + space <= room {
            line.extend([bold(page), words(t, Role::Dim, arrow)]);
        }
        if fmt_cells(&of) + space <= room {
            line.extend([bold(&of), gap(space)]);
        }
    }
    line.into_iter()
        .chain(tabs)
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
    let pieces = tab_pieces(app, row.width)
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
