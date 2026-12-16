//! A setting's pop-up over its list. A choice of setup shows the setup screen's own page: every
//! option with what it means and a sketch of what the picked one does here, drawn in the picked
//! theme when the choice is the theme. A setting of the catalogue shows its editor. Any other row
//! shows its own words. Drawing and the mouse
//! both ask [`popup`], so a click lands on what is drawn.

use crate::app::App;
use crate::app::mode::{Mode, SettingPage};
use crate::cx::Cx;
use crate::pages::Room;
use crate::setup::Choice;
use crate::setup::draw::body::choice_page;
use crate::shell::layout::Frame;
use crate::theme::{Role, Scheme, Theme};
use crate::widgets::popup::{self, Popup};
use ratatui::layout::Rect;
use ratatui::text::Line;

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
    Some(match (&page.choice, &page.editor) {
        (Some(choice), _) => {
            let theme = drawn_in(&app.theme, choice);
            (over, of_choice(&theme, choice, room), theme)
        }
        (None, Some(editor)) => {
            // A project's file by its name in the project, with its line; another from home.
            let root = match cx.catalogue {
                crate::cx::Catalogued::Read(read) => read.root.as_deref(),
                _ => None,
            };
            let short = |path: &str| {
                let inside = crate::catalogue::inside(root, path);
                inside.map_or_else(|| cx.facts.names.path(path), str::to_owned)
            };
            let popup = super::edit::popup(cx.theme, editor, &short, room);
            (over, popup, app.theme)
        }
        (None, None) => (over, of_row(app, cx, page, room)?, app.theme),
    })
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
    Popup {
        title: Line::raw(choice.short.clone()),
        lines,
        tags,
        keys: keys(t, &["↑↓ pick", "←→ in a row", "Enter save", "Esc close"]),
    }
}

/// The selected row's own words, which change nothing.
fn of_row(app: &App, cx: &Cx<'_>, _: &SettingPage, room: Room) -> Option<Popup> {
    let (shown, at) = (app.shown.as_ref()?, app.selected()?);
    let detail = shown.model.detail(cx, at, room);
    let mut title = detail.title;
    if !detail.right.spans.is_empty() {
        title.push_span(cx.theme.span(Role::Dim, "  "));
        title.spans.extend(detail.right.spans);
    }
    Some(Popup {
        title,
        tags: vec![None; detail.lines.len()],
        lines: detail.lines,
        keys: keys(cx.theme, &["Esc close", "c copy"]),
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
