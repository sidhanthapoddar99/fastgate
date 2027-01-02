//! A setting's box over its list. A choice of setup shows the setup screen's own page: every
//! option with what it means and a sketch of what the picked one does here, drawn in the picked
//! theme when the choice is the theme. A setting of the catalogue shows its editor, a config file
//! its text, and any other row its own words. Drawing and the mouse both ask [`popup`], so a
//! click lands on what is drawn.

use crate::app::App;
use crate::app::mode::{Mode, SettingPage};
use crate::cx::Cx;
use crate::pages::{Detail, Room, RowKey};
use crate::setup::Choice;
use crate::setup::draw::body::choice_page;
use crate::shell::layout::Frame;
use crate::theme::{Role, Scheme, Theme};
use crate::widgets::popup::{self, Popup};
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

/// The pop-up of the open setting, what it covers, and the theme it is drawn in.
pub(crate) fn popup(app: &App, cx: &Cx<'_>) -> Option<(Rect, Popup, Theme)> {
    let Mode::Setting(page) = &app.mode else {
        return None;
    };
    let over = Frame::of(app.size).unfiltered();
    let room = Room {
        width: popup::width(over),
        rows: popup::room(over),
    };
    let popup = match page {
        SettingPage::Words => of_row(app, cx, room)?,
        SettingPage::Choice(choice) => {
            let theme = drawn_in(&app.theme, choice);
            return Some((over, of_choice(&theme, choice, room), theme));
        }
        SettingPage::Editor(editor) => {
            super::edit::popup(cx.theme, editor, &|path| short(cx, path), room)
        }
        SettingPage::File(file) => super::file::popup(cx.theme, file, &short(cx, &file.path), room),
        SettingPage::Advice(preview) => super::advice::popup(cx.theme, preview, room),
        SettingPage::Removal(asks) => super::removal::popup(cx, asks, room),
    };
    Some((over, popup, app.theme))
}

/// A project's file by its name in the project, with its line; another from home.
fn short(cx: &Cx<'_>, path: &str) -> String {
    let root = match cx.catalogue {
        crate::cx::Catalogued::Read(read) => read.root.as_deref(),
        _ => None,
    };
    let inside = crate::catalogue::inside(root, path);
    inside.map_or_else(|| cx.facts.names.path(path), str::to_owned)
}

/// The theme the choice picks, while it is the theme's choice, so each one shows as it is.
fn drawn_in(theme: &Theme, choice: &Choice) -> Theme {
    match choice
        .theme
        .then(|| Scheme::named(choice.picked_label()))
        .flatten()
    {
        Some(scheme) => theme.with(scheme),
        None => *theme,
    }
}

fn of_choice(t: &Theme, choice: &Choice, room: Room) -> Popup {
    let (lines, tags) = choice_page(choice, t, usize::from(room.width), usize::from(room.rows));
    let title = Line::from(vec![
        t.span(Role::Dim, "Setup · "),
        Span::styled(choice.title.clone(), t.bold()),
    ]);
    Popup {
        title,
        lines,
        tags,
        keys: match choice.in_row() {
            true => keys(
                t,
                &[
                    if room.width < 66 {
                        "↑↓ pick"
                    } else {
                        "↑↓ select"
                    },
                    "←→ change",
                    "PgUp/PgDn faster",
                    "Enter save",
                    "Esc close",
                ],
            ),
            false => keys(t, &["↑↓ select", "Enter save", "Esc close"]),
        },
    }
}

/// The detail and its pop-up follow the same row and the same first visible line.
pub(crate) struct Reading {
    pub(crate) key: RowKey,
    pub(crate) top: usize,
    pub(crate) rows: usize,
    pub(crate) detail: Detail,
}

pub(crate) fn reading(app: &App, cx: &Cx<'_>) -> Option<Reading> {
    let (shown, at) = (app.shown.as_ref()?, app.selected()?);
    if !shown.model.tells_all() {
        return None;
    }
    let over = Frame::of(app.size).unfiltered();
    let rows = usize::from(popup::room(over));
    let room = Room {
        width: popup::width(over),
        rows: Room::ALL,
    };
    let detail = shown.model.detail(cx, at, room);
    let key = shown.fixed.items.get(at)?.key.clone();
    let read = app.state().read.as_ref().filter(|(row, _)| row == &key);
    let last = detail.lines.len().saturating_sub(rows);
    let top = read.map_or(0, |(_, at)| (*at).min(last));
    Some(Reading {
        key,
        top,
        rows,
        detail,
    })
}

/// The selected row's own words, which change nothing.
fn of_row(app: &App, cx: &Cx<'_>, room: Room) -> Option<Popup> {
    let (shown, at) = (app.shown.as_ref()?, app.selected()?);
    let mut scrolls = false;
    let detail = match reading(app, cx) {
        Some(Reading {
            mut detail,
            top,
            rows,
            ..
        }) => {
            scrolls = detail.lines.len() > rows;
            crate::widgets::details::ruled(cx.theme, &mut detail.lines, room.width);
            detail.lines = detail.lines.into_iter().skip(top).take(rows).collect();
            detail
        }
        None => shown.model.detail(cx, at, room),
    };
    let mut title = detail.title;
    if !detail.right.spans.is_empty() {
        title.push_span(cx.theme.span(Role::Dim, "  "));
        title.spans.extend(detail.right.spans);
    }
    Some(Popup {
        title,
        tags: vec![None; detail.lines.len()],
        lines: detail.lines,
        keys: match shown.model.repair(cx, at) {
            Some(_) => keys(cx.theme, &["Enter turn it on now", "Esc close", "c copy"]),
            None if scrolls => keys(cx.theme, &["↑↓ scroll", "Esc close", "c copy"]),
            None => keys(cx.theme, &["Esc close", "c copy"]),
        },
    })
}

/// Each key and what it does, the key in the accent colour.
pub(super) fn keys(t: &Theme, said: &[&str]) -> Line<'static> {
    let mut line = Line::default();
    for (at, words) in said.iter().enumerate() {
        let (key, what) = words.split_once(' ').unwrap_or((words, ""));
        if at > 0 {
            line.push_span(t.span(Role::Dim, "   "));
        }
        line.push_span(t.span(Role::Accent, key.to_owned()));
        line.push_span(t.span(Role::Dim, format!(" {what}")));
    }
    line
}
