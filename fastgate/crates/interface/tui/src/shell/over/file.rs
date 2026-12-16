//! A config file's box: its text with line numbers, read only, scrolled from its first line in
//! view. One line on top says to edit the file in an editor, with its path.

use crate::app::mode::FileBox;
use crate::pages::Room;
use crate::shell::layout::Frame;
use crate::theme::{Role, Theme};
use crate::widgets::popup::{self, Popup, rule};
use crate::widgets::wrapped;
use ratatui::text::{Line, Span};

/// The lines over the text: where to edit it, and a rule.
const HEAD: u16 = 2;

/// The rows of text the box shows in a window of `size`, for scrolling.
pub(crate) fn rows(size: (u16, u16)) -> usize {
    let over = Frame::of(size).unfiltered();
    usize::from(popup::room(over).saturating_sub(HEAD))
}

/// `short` names the file as the person reads it.
pub(super) fn popup(t: &Theme, file: &FileBox, short: &str, room: Room) -> Popup {
    let rows = usize::from(room.rows.saturating_sub(HEAD));
    let said = format!("Read only. To change it, edit {short} in your editor.");
    let mut lines = wrapped(t, Role::Dim, &said, room.width);
    lines.truncate(1);
    lines.push(rule(t, room.width));
    match &file.read {
        None => lines.push(Line::from(t.span(Role::Dim, "Reading…"))),
        Some(Err(why)) => lines.extend(wrapped(
            t,
            Role::Bad,
            &format!("It could not be read: {why}"),
            room.width,
        )),
        Some(Ok(_)) => lines.extend(text(t, file, rows)),
    }
    Popup {
        title: title(t, file, short),
        tags: vec![None; lines.len()],
        lines,
        keys: super::setting::keys(
            t,
            &[
                "↑↓ scroll",
                "PgUp PgDn a screen",
                "c copy the path",
                "Esc close",
            ],
        ),
    }
}

/// `<role> · <short path>`, and where the lines in view are when not all fit.
fn title(t: &Theme, file: &FileBox, short: &str) -> Line<'static> {
    Line::from(vec![
        t.span(Role::Dim, format!("{} · ", file.role)),
        Span::styled(short.to_owned(), t.bold()),
    ])
}

/// The lines in view, each after its number in the dim colour.
fn text(t: &Theme, file: &FileBox, rows: usize) -> Vec<Line<'static>> {
    let all = file.lines();
    let width = all.len().max(1).to_string().len();
    all.iter()
        .enumerate()
        .skip(file.top)
        .take(rows)
        .map(|(at, line)| {
            Line::from(vec![
                t.span(Role::Dim, format!("{:>width$}  ", at + 1)),
                t.span(Role::Text, line.replace('\t', "    ")),
            ])
        })
        .collect()
}
