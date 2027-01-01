//! The rows at the foot: the keys that do something now, and above them a notice or the text
//! that is looked for.

mod run;

use crate::app::act::{Act, By};
use crate::app::keys::{self, Where};
use crate::app::log::LogState;
use crate::app::mode::{Mode, SettingPage};
use crate::app::{App, Notice, Shown};
use crate::copy::Takes;
use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Copied, Enter, Item, Page};
use crate::shell::bars::filter;
use crate::shell::layout::NOTICE;
use crate::shell::{lines_at, put};
use crate::theme::Role;
use crate::widgets::broken;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

/// A key and its word. A smaller `rank` stays longer when there is no room for all.
struct Hint {
    key: &'static str,
    word: String,
    rank: u8,
}

pub(super) fn keys(app: &App, buf: &mut Buffer, row: Rect) {
    let t = &app.theme;
    let mut hints = hints(app);
    let room = usize::from(row.width.saturating_sub(2));
    while width(&hints) > room {
        let Some(last) = (0..hints.len()).max_by_key(|i| hints[*i].rank) else {
            break;
        };
        hints.remove(last);
    }
    // Help and quit stand at the right edge, where they are found on every page.
    let (right, left): (Vec<Hint>, Vec<Hint>) = hints
        .into_iter()
        .partition(|h| matches!(h.word.as_str(), "explain" | "help" | "quit"));
    let right = hinted(t, right);
    let room = row.width.saturating_sub(2);
    lines_at(
        buf,
        row,
        1,
        [crate::widgets::ends(hinted(t, left), right, room)],
    );
}

fn hinted(t: &crate::theme::Theme, hints: Vec<Hint>) -> Line<'static> {
    let mut line = Line::default();
    for hint in hints {
        if !line.spans.is_empty() {
            line.push_span(Span::raw("  "));
        }
        line.push_span(Span::styled(hint.key, t.bold()));
        line.push_span(t.span(Role::Dim, format!(" {}", hint.word)));
    }
    line
}

fn width(hints: &[Hint]) -> usize {
    let texts = hints
        .iter()
        .map(|h| fmt::cells(h.key) + 1 + fmt::cells(&h.word));
    texts.sum::<usize>() + 2 * hints.len().saturating_sub(1)
}

fn hints(app: &App) -> Vec<Hint> {
    let place = app.place();
    let at = |act: Act, word: &str, rank: u8| Hint {
        key: keys::name(place, act),
        word: word.to_owned(),
        rank,
    };
    let select = Act::Move(By::Rows(1));
    // Another program waits in this one's place: the key that starts it stands first.
    let restart = app
        .upgrade
        .restart()
        .ok()
        .map(|()| at(Act::Restart, "restart now", 0));
    let hints = match &app.mode {
        Mode::Finding | Mode::FindingInLog(_) => vec![
            at(select, "move", 2),
            at(Act::Keep, "keep", 0),
            at(Act::Back, "clear", 1),
        ],
        Mode::Reasoning(_) => vec![at(Act::Keep, "ignore it", 0), at(Act::Back, "cancel", 0)],
        Mode::Picking(_) => vec![
            at(select, "select", 2),
            Hint {
                key: "type",
                word: "to narrow".into(),
                rank: 3,
            },
            at(Act::Keep, "pick", 0),
            at(Act::Back, "close", 1),
        ],
        Mode::Explaining { .. } => vec![
            at(Act::Back, "close", 0),
            at(select, "scroll", 1),
            at(Act::Quit, "quit", 2),
        ],
        Mode::Opened(opened) => run::keys((app, opened), at),
        Mode::Setting(SettingPage::Choice(_)) => vec![
            at(select, "pick", 1),
            at(Act::Enter, "save", 0),
            at(Act::Back, "close", 0),
            at(Act::Explain, "help", 2),
            at(Act::Quit, "quit", 3),
        ],
        Mode::Setting(SettingPage::Advice(_)) => vec![
            at(Act::Enter, "save", 0),
            at(Act::Back, "change nothing", 0),
            at(Act::Explain, "help", 2),
            at(Act::Quit, "quit", 3),
        ],
        Mode::Setting(SettingPage::Removal(asks)) => vec![
            at(select, "pick", 1),
            at(Act::Enter, if asks.remove { "remove" } else { "cancel" }, 0),
            at(Act::Back, "close", 0),
            at(Act::Explain, "help", 2),
            at(Act::Quit, "quit", 3),
        ],
        Mode::Setting(SettingPage::Editor(e)) if e.typing => vec![
            at(Act::Keep, "done", 0),
            at(Act::Cursor(1), "cursor", 2),
            at(Act::Back, "stop typing", 1),
        ],
        Mode::Setting(SettingPage::Editor(e)) if e.edits() => vec![
            at(select, "select", 1),
            at(Act::Enter, "choose", 0),
            at(Act::Save, "save", 0),
            at(Act::Back, "close", 0),
            at(Act::Explain, "help", 2),
            at(Act::Quit, "quit", 3),
        ],
        Mode::Setting(SettingPage::Words) if app.repair().is_some() => vec![
            at(Act::Enter, TURN_ON, 0),
            at(Act::Back, "close", 0),
            at(Act::Explain, "help", 1),
            at(Act::Quit, "quit", 2),
        ],
        Mode::Setting(_) => vec![
            at(Act::Back, "close", 0),
            at(Act::Explain, "help", 1),
            at(Act::Quit, "quit", 2),
        ],
        Mode::Page => of_page(app, at),
        Mode::Menu => vec![
            at(Act::Turn(1), "pages", 1),
            at(Act::Into, "go in", 0),
            at(Act::Explain, "help", 2),
            at(Act::Quit, "quit", 3),
        ],
    };
    // Where the keys go to a text, this one is a letter.
    let restart = restart.filter(|hint| !hint.key.is_empty());
    restart.into_iter().chain(hints).collect()
}

/// Of a row whose command does that.
const TURN_ON: &str = "turn it on now";

/// The longest name of a project in the words of a key.
const NAME: usize = 16;

/// What Enter does, in a few words.
fn deeper(app: &App) -> String {
    match app.enter() {
        Enter::Nothing => "",
        Enter::Run(_) | Enter::Project(_) | Enter::AllProjects => "open",
        Enter::Cause { .. } => "open log",
        Enter::Go {
            page: Page::Speed, ..
        } => "its times",
        Enter::Go {
            page: Page::Vulnerabilities,
            ..
        } => "its findings",
        Enter::Go { .. } => "its runs",
        Enter::Runs { project, .. } => {
            let name = app.cx().map(|cx| cx.facts.names.project(&project));
            return format!("runs of {}", fmt::fit(&name.unwrap_or(project), NAME));
        }
        Enter::NextTheme => "change theme",
        Enter::Setting => "open",
        Enter::Choose(_) => "change",
        Enter::Copy => "copy",
        Enter::LeftOut if app.scope.worth.all => "hide them",
        Enter::LeftOut => "show them",
        Enter::CheckUpdates => "look now",
        Enter::InstallUpdate if app.upgrade.offer().is_some() => "install",
        Enter::InstallUpdate => "why not",
        Enter::Export => "export",
        Enter::ChooseTemporary => "choose",
        Enter::RemoveProjects => "show what goes",
    }
    .into()
}

fn of_page(app: &App, at: impl Fn(Act, &str, u8) -> Hint) -> Vec<Hint> {
    let mut hints = Vec::new();
    let counts = |s: &Shown| (s.rows.len(), s.fixed.items.len(), s.fixed.sorts.len());
    let (rows, items, sorts) = app.shown.as_ref().map_or((0, 0, 0), counts);
    if rows > 1 {
        hints.push(at(Act::Move(By::Rows(1)), "select", 2));
    }
    let word = deeper(app);
    if !word.is_empty() {
        hints.push(at(Act::Enter, &word, 1));
    }
    if items > 1 {
        hints.push(at(Act::Find, "find", 6));
    }
    if sorts > 0 && rows > 1 {
        hints.push(at(Act::Sort(1), "sort", 8));
    }
    hints.extend(row_keys(app, &at));
    if let Some(cx) = app.cx() {
        hints.extend(narrowing_keys(app, &cx, &at));
        if app.page == Page::Global {
            hints.extend(project_keys(app, &at));
            hints.push(at(Act::Advice, "recommended", 4));
            hints.push(at(Act::AllAdvice, "all of them", 5));
        }
        if app.page == Page::Vulnerabilities {
            hints.push(at(Act::ReadLists, "read lists", 8));
        }
        if app.page.has_tabs() {
            hints.extend(tab_keys(app, &at));
        }
        if app.page == Page::Improve {
            hints.extend(improve_keys(app, &at));
        }
        hints.push(at(Act::Explain, "explain", 3));
    }
    if let Some(word) = undoes(app) {
        hints.push(at(Act::Back, word, 0));
    }
    hints.push(at(Act::Quit, "quit", 1));
    hints
}

fn tab_keys(app: &App, at: &impl Fn(Act, &str, u8) -> Hint) -> Vec<Hint> {
    let mut hints = Vec::new();
    if app.scope.opened() {
        hints.push(at(Act::Tab(1), "tab", 2));
        if app.page == Page::Activity {
            hints.extend(activity_keys(app, at));
        }
        if app.page == Page::Analytics {
            if app.scope.study.view == crate::model::study::View::Compare {
                hints.push(at(Act::Against, "versions", 4));
            }
            if app.scope.study.export.is_some() {
                hints.push(at(Act::Project, "project", 7));
            }
        }
    }
    if app.page == Page::Analytics {
        hints.push(at(Act::Source, "export", 6));
    }
    hints
}

/// What the filter line and the list of projects leave out or count too.
fn narrowing_keys(app: &App, cx: &Cx<'_>, at: &impl Fn(Act, &str, u8) -> Hint) -> Vec<Hint> {
    let mut hints = Vec::new();
    if !filter::days_of(app).is_empty() {
        hints.push(at(Act::Range, "days", 5));
    }
    if filter::counts_runs(app.page) && filter::left_out(app).is_some() {
        let word = if app.scope.narrowed {
            "full runs"
        } else {
            "all runs"
        };
        hints.push(at(Act::Narrowed, word, 7));
    }
    if cx.lists_projects() && cx.temporary() > 0 {
        let known = cx.temporary();
        let word = match app.scope.temporary {
            true => "hide temporary".to_owned(),
            false => format!("{known} temporary"),
        };
        hints.push(at(Act::Temporary, &word, 9));
    }
    hints
}

/// What the selected row alone offers beside Enter.
fn row_keys(app: &App, at: &impl Fn(Act, &str, u8) -> Hint) -> Vec<Hint> {
    // The key of the tabs, which a page with runs does not have.
    let picture = Hint {
        word: run::name_of(app.scope.shape.shows.other()).to_owned(),
        ..at(Act::Tab(1), "", 8)
    };
    let keys = [
        (app.repair().is_some(), at(Act::TurnOn, TURN_ON, 1)),
        (copies(app), at(Act::Copy, "copy", 4)),
        (has_id(app), at(Act::CopyId, "copy ID", 9)),
        (linked(app), at(Act::OpenRun, "its run", 6)),
        (app.run_in_view().is_some(), picture),
    ];
    let offered = keys.into_iter().filter(|(offers, _)| *offers);
    offered.map(|(_, hint)| hint).collect()
}

/// What chooses the selected project and removes the chosen ones.
fn project_keys(app: &App, at: &impl Fn(Act, &str, u8) -> Hint) -> Vec<Hint> {
    let item = || app.shown.as_ref()?.item(app.position()?);
    let on = item().is_some_and(|item| item.key.as_project().is_some());
    let mut hints = Vec::new();
    if on {
        hints.push(at(Act::Choose, "choose", 1));
    }
    if !app.projects.chosen.is_empty() {
        hints.push(at(Act::RemoveProjects, "remove", 1));
    }
    hints
}

/// What Improve offers for the selected row, and for what its list leaves out.
fn improve_keys(app: &App, at: &impl Fn(Act, &str, u8) -> Hint) -> Vec<Hint> {
    let Some(shown) = &app.shown else {
        return Vec::new();
    };
    let ways = app
        .selected()
        .map_or(0, |row| shown.model.ways(row).keys.len());
    let is_line = |item: &Item| item.key.0 == crate::pages::improve::LEFT_OUT;
    let keys = [
        (ways > 0, at(Act::Mark, "status", 3)),
        (ways > 1, at(Act::Tab(1), "other way", 2)),
        (
            shown.fixed.items.iter().any(is_line),
            at(Act::LeftOut, "left out", 5),
        ),
        (
            shown.model.sets_apart(),
            at(Act::Shows, app.scope.worth.shows.next().word(), 4),
        ),
    ];
    let offered = keys.into_iter().filter(|(offers, _)| *offers);
    offered.map(|(_, hint)| hint).collect()
}

/// `m` and `b`, on the tabs whose graphs they change.
fn activity_keys(app: &App, at: &impl Fn(Act, &str, u8) -> Hint) -> Vec<Hint> {
    use crate::model::look::Tab;
    match app.scope.look.tab {
        Tab::Runs => vec![at(Act::Measure, "count", 4), at(Act::Colour, "colours", 6)],
        Tab::Agents | Tab::Calendar => vec![at(Act::Measure, "count", 4)],
        Tab::Summary | Tab::Machine => Vec::new(),
    }
}

/// What Esc does on a page, when it does anything.
fn undoes(app: &App) -> Option<&'static str> {
    let find = &app.state().find;
    if !find.is_empty() && find != app.brought() {
        Some("clear find")
    } else if !app.trail.is_empty() {
        Some("back")
    } else {
        app.has_projects_above().then_some("projects")
    }
}

/// Whether `o` shows the selected row's run.
fn linked(app: &App) -> bool {
    let (Some(cx), Some(shown), Some(at)) = (app.cx(), &app.shown, app.selected()) else {
        return false;
    };
    shown.model.linked_run(&cx, at).is_some()
}

/// Whether `c` sends something for the selected row.
fn copies(app: &App) -> bool {
    let (Some(cx), Some(shown)) = (app.cx(), &app.shown) else {
        return false;
    };
    shown.model.page_command().is_some()
        || app
            .selected()
            .is_some_and(|at| matches!(shown.model.copy(&cx, at), Copied::Text { .. }))
}

/// Whether the selected row's detail is about a run with an ID, which `i` copies.
fn has_id(app: &App) -> bool {
    let (Some(cx), Some(shown), Some(at)) = (app.cx(), &app.shown, app.selected()) else {
        return false;
    };
    shown.model.run_id(&cx, at).is_some()
}

/// A notice, which may cover the last rows of the page, or the text that is looked for.
pub(super) fn notice(app: &App, buf: &mut Buffer, row: Rect) {
    let width = row.width.saturating_sub(2);
    let lines = match &app.notice {
        Some(notice) => said(app, notice, width),
        None => (asked(app, width).or_else(|| looking(app)))
            .into_iter()
            .collect(),
    };
    let height = u16::try_from(lines.len()).unwrap_or(0).min(NOTICE);
    let top = row.bottom() - height;
    if height > 1 {
        // What it covers must not show through.
        let area = Rect::new(row.x, top, row.width, height);
        ratatui::widgets::Widget::render(ratatui::widgets::Clear, area, buf);
        buf.set_style(area, app.theme.base());
    }
    for (y, line) in (top..).zip(lines.into_iter().take(usize::from(NOTICE))) {
        put(buf, row.x + 1, y, width, line);
    }
}

fn said(app: &App, notice: &Notice, width: u16) -> Vec<Line<'static>> {
    let t = &app.theme;
    let (text, note) = match notice {
        Notice::ClearRam => {
            return vec![Line::from(
                t.span(Role::Accent, "Clear idle Rust builds from RAM? [y/N]"),
            )];
        }
        Notice::Said(text) => return vec![Line::from(t.span(Role::Accent, text.clone()))],
        Notice::Hover(text) => return vec![Line::from(t.span(Role::Text, text.clone()))],
        Notice::Failed(text) => {
            return vec![Line::from(t.span(Role::Bad, format!("! {text}")))];
        }
        Notice::Sent { text, note } => (text, note),
    };
    // The view takes the mouse, so a plain drag selects nothing; most terminals select with Shift.
    let head = match app.takes {
        Takes::Never => "This terminal cannot take a copy. Hold Shift to select it here:",
        _ => "Sent to the clipboard. If paste gives nothing, hold Shift to select it here:",
    };
    let mut lines = vec![Line::from(t.span(Role::Accent, head))];
    let mut notes: Vec<String> = note.iter().cloned().collect();
    if app.takes == Takes::Tmux {
        notes.push("tmux passes it on only with `set -g set-clipboard on`.".into());
    }
    let notes = notes.join(" ");
    let room = usize::from(NOTICE) - 1 - usize::from(!notes.is_empty());
    let pieces = broken(text, width);
    let more = pieces.len() > room;
    for (at, piece) in pieces.into_iter().take(room).enumerate() {
        let piece = match more && at + 1 == room {
            true => format!(
                "{}…",
                fmt::fit(&piece, usize::from(width) - 1).trim_end_matches('…')
            ),
            false => piece,
        };
        lines.push(Line::from(Span::styled(piece, t.bold())));
    }
    if !notes.is_empty() {
        lines.push(Line::from(t.span(Role::Dim, notes)));
    }
    lines
}

/// The line that asks why an entry is ignored. Of a long reason the end stays in view.
fn asked(app: &App, width: u16) -> Option<Line<'static>> {
    let Mode::Reasoning(reason) = &app.mode else {
        return None;
    };
    const ASKS: &str = "why ignore it: ";
    let t = &app.theme;
    let room = usize::from(width).saturating_sub(ASKS.len() + 1);
    let mut text = reason.text.as_str();
    while fmt::cells(text) > room {
        let mut rest = text.chars();
        rest.next();
        text = rest.as_str();
    }
    Some(Line::from(vec![
        t.span(Role::Dim, ASKS),
        Span::styled(text.to_owned(), t.bold()),
        t.span(Role::Accent, "▏"),
    ]))
}

/// The text of the find field, and how many rows or lines hold it.
fn looking(app: &App) -> Option<Line<'static>> {
    let t = &app.theme;
    let (name, text, typing, count) = match &app.mode {
        Mode::Page | Mode::Finding => {
            let shown = app.shown.as_ref()?;
            let (some, all) = (shown.rows.len() as u64, shown.fixed.items.len() as u64);
            // The store found a window's rows, and counts the whole list. Before them stands what
            // runs and waits, which is found here.
            let (some, all) = shown.paged().map_or((some, all), |p| {
                let before = shown.before_window();
                ((before + p.total) as u64, (p.from + p.all) as u64)
            });
            let count = format!("{} of {} match", fmt::number(some), fmt::number(all));
            let typing = matches!(app.mode, Mode::Finding);
            ("find", &app.state().find, typing, count)
        }
        Mode::Opened(run) | Mode::FindingInLog(run) => {
            let hits = run.hits();
            let at = run.hit.and_then(|hit| hits.iter().position(|h| *h == hit));
            let all = fmt::number(hits.len() as u64);
            let count = match (at, &run.log) {
                (Some(at), _) => format!("match {} of {all}", fmt::number(at as u64 + 1)),
                (None, LogState::Reading { .. }) => "reading the log".into(),
                (None, LogState::Read(_)) => "no match".into(),
                (None, LogState::Missing(_)) => "no log to search".into(),
            };
            ("search", &run.find, app.place() == Where::Typing, count)
        }
        _ => return None,
    };
    if text.is_empty() && !typing {
        return None;
    }
    let count = if text.is_empty() {
        String::new()
    } else {
        format!("   {count}")
    };
    Some(Line::from(vec![
        t.span(Role::Dim, format!("{name}: ")),
        Span::styled(text.clone(), t.bold()),
        t.span(Role::Accent, if typing { "▏" } else { "" }),
        t.span(Role::Dim, count),
    ]))
}
