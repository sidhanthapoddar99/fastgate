//! What taking every recommended option would change, a line for each setting, before it is saved.

use crate::fmt;
use crate::pages::Room;
use crate::pages::setup::advice::Preview;
use crate::shell::layout::Frame;
use crate::theme::{Role, Theme};
use crate::widgets::popup::{self, Popup, rule};
use crate::widgets::wrapped;
use ratatui::text::{Line, Span};

const SAID: &str = "Enter takes these settings out of the machine's fastgate.toml, so fastgate's \
                    defaults hold. Every other key and comment stays.";

/// The lines over the list: what Enter does, on at most two, and a rule.
const HEAD: u16 = 3;

/// The settings the box lists at once in a window of `size`, for scrolling.
pub(crate) fn rows(size: (u16, u16)) -> usize {
    let over = Frame::of(size).unfiltered();
    usize::from(popup::room(over).saturating_sub(HEAD)).max(1)
}

pub(super) fn popup(t: &Theme, preview: &Preview, room: Room) -> Popup {
    let mut lines = wrapped(t, Role::Dim, SAID, room.width);
    lines.truncate(usize::from(HEAD) - 1);
    lines.push(rule(t, room.width));
    let offers = &preview.offers;
    let rows = usize::from(room.rows.saturating_sub(HEAD)).max(1);
    let width = usize::from(room.width);
    let name = offers.iter().map(|o| fmt::cells(&o.title)).max();
    let name = name.unwrap_or(0).min(width / 2);
    for offer in offers.iter().skip(preview.top).take(rows) {
        let title = fmt::fit(&offer.title, name);
        let gap = " ".repeat(name - fmt::cells(&title) + 2);
        let change = format!("{} → {}", offer.now, offer.to);
        lines.push(Line::from(vec![
            Span::raw(format!("{title}{gap}")),
            Span::raw(fmt::fit(&change, width.saturating_sub(name + 2))),
        ]));
    }
    let count = fmt::count(offers.len() as u64, "setting", "settings");
    let mut title = Line::from(vec![
        t.span(Role::Dim, "Global · "),
        Span::styled(format!("Take the recommended option of {count}"), t.bold()),
    ]);
    let mut said = vec!["Enter save", "Esc change nothing"];
    if offers.len() > rows {
        let last = (preview.top + rows).min(offers.len());
        let seen = format!("  {} to {last}", preview.top + 1);
        title.push_span(t.span(Role::Dim, seen));
        said.insert(0, "↑↓ scroll");
    }
    Popup {
        title,
        tags: vec![None; lines.len()],
        lines,
        keys: super::setting::keys(t, &said),
    }
}
