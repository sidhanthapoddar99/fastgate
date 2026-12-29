//! The selected row in full: why something is off and the command that turns it on, or what a
//! setting does.

use super::ability::Ability;
use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Detail, Room};
use crate::theme::Role;
use crate::widgets;
use crate::widgets::details::Button;
use crate::widgets::told_in;
use fastgate_status::Switch;
use ratatui::text::Line;

const NAME: u16 = 14;

pub(super) fn word(state: Switch) -> &'static str {
    match state {
        Switch::On => "on",
        Switch::Off => "off",
        Switch::Unknown => fmt::UNKNOWN,
    }
}

/// After the state of what is set up and not on yet.
const WAITS: &str = " until your next login";

/// What a row's command is called, and the command.
fn command(cx: &Cx<'_>, name: &str, command: &str, width: u16) -> Vec<Line<'static>> {
    widgets::commands(cx.theme, (name, NAME), command, width)
}

pub(super) fn ability(cx: &Cx<'_>, a: &Ability, room: Room) -> Detail {
    let whole = ability_lines(cx, a, room, usize::MAX);
    // In a small room each sentence gives way first, so the command stays in sight.
    let lines = match whole.len() <= usize::from(room.rows) {
        true => whole,
        false => ability_lines(cx, a, room, 0),
    };
    let waits = if a.waits.is_some() { WAITS } else { "" };
    let title = format!("{}: {}{waits}", a.title, word(a.state));
    Detail::titled(cx, title, String::new(), lines)
}

/// Why or how, without it, the command that turns it on and what that does. `most`: the lines
/// a sentence may take, or 0 for the fewest that still say it.
fn ability_lines(cx: &Cx<'_>, a: &Ability, room: Room, most: usize) -> Vec<Line<'static>> {
    let on = a.state == Switch::On;
    let name = if on { "How" } else { "Why" };
    let enable = a.repair();
    let rows = usize::from(room.rows);
    let fit = |small: usize| if most == 0 { small } else { most };
    let first = rows
        .saturating_sub(2 * usize::from(enable.is_some()))
        .clamp(1, 2);
    let mut lines = told_in(cx.theme, (name, &a.how), (room.width, NAME), fit(first));
    if let Some(without) = a.without.filter(|_| !on && room.rows > 2) {
        let small = if room.rows > 4 { 3 } else { 1 };
        let said = ("Without it", without);
        lines.extend(told_in(cx.theme, said, (room.width, NAME), fit(small)));
    }
    if let Some(enable) = enable {
        lines.extend(command(cx, "Turn it on", enable, room.width));
        let button = Button::TurnOn.spans(cx.theme, true);
        lines.push(widgets::label(cx.theme, "", NAME, button));
        if let Some(then) = a.then {
            lines.extend(told_in(cx.theme, ("", then), (room.width, NAME), fit(1)));
        }
    }
    if let Some(waits) = &a.waits {
        let said = format!("Your part: {waits}.");
        lines.extend(told_in(
            cx.theme,
            ("To finish", &said),
            (room.width, NAME),
            fit(2),
        ));
    }
    lines.truncate(rows);
    lines
}

/// The row that stands for everything that is on.
pub(super) fn folded(cx: &Cx<'_>, abilities: &[Ability], room: Room) -> Detail {
    let on = abilities.iter().filter(|a| a.state == Switch::On);
    let titles: Vec<&str> = on.map(|a| a.title.as_str()).collect();
    Detail {
        title: Line::raw(format!(
            "{} that work",
            fmt::count(titles.len() as u64, "ability", "abilities")
        )),
        right: Line::default(),
        lines: told_in(
            cx.theme,
            ("On", &titles.join("; ")),
            (room.width, NAME),
            room.rows.into(),
        ),
        ..Detail::default()
    }
}

/// A warning of the settings, or why there are none.
pub(super) fn note(cx: &Cx<'_>, title: &str, text: &str, room: Room) -> Detail {
    let foot = command(cx, "See it all", super::SHOW, room.width);
    let most = usize::from(room.rows).saturating_sub(foot.len()).max(1);
    let mut lines = told_in(cx.theme, ("Why", text), (room.width, NAME), most);
    lines.extend(foot);
    Detail::titled(cx, title.to_owned(), String::new(), lines)
}

/// Where a setup page's settings would be set, when it has none.
pub(super) fn no_settings(cx: &Cx<'_>, shelf: super::Shelf) -> Vec<Line<'static>> {
    let t = cx.theme;
    let (said, how) = match shelf {
        super::Shelf::Project => (
            "This project sets nothing of its own; it runs on fastgate's defaults.",
            "Put a setting in .fastgate/fastgate.yaml, which the project shares through git.",
        ),
        super::Shelf::Local => (
            "You keep no settings of your own in this checkout.",
            "Put them in .fastgate/local/fastgate.yaml. Git does not keep that folder.",
        ),
        super::Shelf::Machine => (
            "fastgate keeps no settings for this machine yet.",
            "They go in fastgate.yaml in fastgate's home.",
        ),
        super::Shelf::All => ("No settings are in force here.", ""),
    };
    vec![
        Line::from(t.span(Role::Text, said)),
        Line::from(t.span(Role::Dim, how)),
    ]
}
