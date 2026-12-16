//! The selected row in full: why something is off and the command that turns it on, or what a
//! setting does.

use super::ability::Ability;
use super::setting;
use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::pages::{Detail, Room};
use crate::say;
use crate::theme::Role;
use crate::widgets::told_in;
use crate::widgets::{self, label};
use fastgate_status::{ConfigRow, ConfigView, Switch};
use ratatui::text::Line;

const NAME: u16 = 14;

pub(super) fn word(state: Switch) -> &'static str {
    match state {
        Switch::On => "on",
        Switch::Off => "off",
        Switch::Unknown => fmt::UNKNOWN,
    }
}

/// What a row's command is called, and the command. Where it would be cut it wraps under its
/// name, and the key that copies it takes a line of its own.
fn command(cx: &Cx<'_>, name: &str, command: &str, width: u16) -> Vec<Line<'static>> {
    widgets::commands(cx.theme, (name, NAME), command.to_owned(), width, false)
}

pub(super) fn ability(cx: &Cx<'_>, a: &Ability, room: Room) -> Detail {
    let whole = ability_lines(cx, a, room, usize::MAX);
    // In a small room each sentence gives way first, so the command stays in sight.
    let lines = match whole.len() <= usize::from(room.rows) {
        true => whole,
        false => ability_lines(cx, a, room, 0),
    };
    let title = format!("{}: {}", a.title, word(a.state));
    Detail::new(cx, title, String::new(), lines)
}

/// Why or how, without it, the command that turns it on and what that does. `most`: the lines
/// a sentence may take, or 0 for the fewest that still say it.
fn ability_lines(cx: &Cx<'_>, a: &Ability, room: Room, most: usize) -> Vec<Line<'static>> {
    let on = a.state == Switch::On;
    let name = if on { "How" } else { "Why" };
    let enable = a.enable.as_ref().filter(|_| !on);
    let rows = usize::from(room.rows);
    let fit = |small: usize| if most == 0 { small } else { most };
    let first = rows
        .saturating_sub(usize::from(enable.is_some()))
        .clamp(1, 2);
    let mut lines = told_in(cx.theme, (name, &a.how), (room.width, NAME), fit(first));
    if let Some(without) = a.without.filter(|_| !on && room.rows > 2) {
        let small = if room.rows > 4 { 3 } else { 1 };
        let said = ("Without it", without);
        lines.extend(told_in(cx.theme, said, (room.width, NAME), fit(small)));
    }
    if let Some(enable) = enable {
        lines.extend(command(cx, "Turn it on", enable, room.width));
        if let Some(then) = a.then {
            lines.extend(told_in(cx.theme, ("", then), (room.width, NAME), fit(1)));
        }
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
    }
}

/// A warning of the settings, or why there are none.
pub(super) fn note(cx: &Cx<'_>, title: &str, text: &str, room: Room) -> Detail {
    let foot = command(cx, "See it all", super::SHOW, room.width);
    let most = usize::from(room.rows).saturating_sub(foot.len()).max(1);
    let mut lines = told_in(cx.theme, ("Why", text), (room.width, NAME), most);
    lines.extend(foot);
    Detail::new(cx, title.to_owned(), String::new(), lines)
}

pub(super) fn setting(cx: &Cx<'_>, config: &ConfigView, row: &ConfigRow, room: Room) -> Detail {
    let width = usize::from(room.width);
    let value = setting::value(row);
    let place = setting::place(cx, config, row);
    let place = if setting::changed(row) {
        format!("set in {place}")
    } else {
        "not set, so the default holds".into()
    };
    let title = format!("{}: {value}", row.key);
    // A value that does not fit the title gets its own row.
    let long = fmt::cells(&title) + 2 + fmt::cells(&place) > width;
    let value = long.then_some(value.as_str());
    let whole = setting_lines(cx, row, value, room, false);
    // In a small room each sentence gives way, so the command stays in sight.
    let lines = match whole.len() <= usize::from(room.rows) {
        true => whole,
        false => setting_lines(cx, row, value, room, true),
    };
    Detail::new(
        cx,
        if long { row.key.clone() } else { title },
        say::tail(&place, width * 3 / 5),
        lines,
    )
}

/// The value where the title has no room for it, what it does, what it wins over and the
/// command that says more. `tight`: each sentence in the fewest lines that still say it.
fn setting_lines(
    cx: &Cx<'_>,
    row: &ConfigRow,
    value: Option<&str>,
    room: Room,
    tight: bool,
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let rows = usize::from(room.rows);
    let most = |small: usize| if tight { small } else { usize::MAX };
    let mut lines = Vec::new();
    if let Some(value) = value {
        let said = ("Value", value);
        lines.extend(told_in(
            t,
            said,
            (room.width, NAME),
            most((rows / 2).max(1)),
        ));
    }
    let over = overrides(row).filter(|_| rows > 2);
    let more = command(cx, "Read more", &super::explain(&row.key), room.width);
    let more = if rows > 2 { more } else { Vec::new() };
    let taken = lines.len() + usize::from(over.is_some()) + more.len();
    let does_most = rows.saturating_sub(taken).max(1);
    lines.extend(does(cx, &row.key, room.width, most(does_most)));
    if let Some(over) = over {
        let said = ("Wins over", over.as_str());
        lines.extend(told_in(t, said, (room.width, NAME), most(1)));
    }
    lines.extend(more);
    lines.truncate(rows);
    lines
}

fn overrides(row: &ConfigRow) -> Option<String> {
    let files = u64::from(row.overrides);
    let places = fmt::count(files, "other place", "other places");
    (files > 0).then(|| format!("the same setting in {places}"))
}

fn does(cx: &Cx<'_>, key: &str, width: u16, most: usize) -> Vec<Line<'static>> {
    let t = cx.theme;
    let dim = |text: String| {
        vec![label(
            t,
            "What it does",
            NAME,
            vec![t.span(Role::Dim, text)],
        )]
    };
    match cx.facts.abouts.get(key) {
        None => dim("reading…".into()),
        Some(Ok(text)) if text.trim().is_empty() => dim("fastgate has no words for it".into()),
        Some(Ok(text)) => told_in(cx.theme, ("What it does", text), (width, NAME), most),
        Some(Err(why)) => told_in(
            cx.theme,
            ("What it does", &format!("unknown: {why}")),
            (width, NAME),
            most,
        ),
    }
}

/// The title and the text of the row that stands where the settings would be.
pub(super) fn missing(gap: &Gap) -> (&'static str, String) {
    match gap {
        Gap::Reading => (
            "The settings are being read",
            "The next reading has them.".into(),
        ),
        Gap::Nothing(why) => ("This folder has no settings of its own", why.clone()),
        Gap::Unknown(why) => ("The settings could not be read", why.clone()),
    }
}

/// Where a setup page's settings would be set, when it has none.
pub(super) fn no_settings(cx: &Cx<'_>, shelf: super::Shelf) -> Vec<Line<'static>> {
    let t = cx.theme;
    let (said, how) = match shelf {
        super::Shelf::Project => (
            "This project sets nothing of its own; it runs on fastgate's defaults.",
            "Put a setting in fastgate.toml, which the project shares through git.",
        ),
        super::Shelf::Local => (
            "You keep no settings of your own in this checkout.",
            "Put them in fastgate.local.toml beside fastgate.toml. Keep it out of git.",
        ),
        super::Shelf::Machine | super::Shelf::All => ("No settings are in force here.", ""),
    };
    vec![
        Line::from(t.span(Role::Text, said)),
        Line::from(t.span(Role::Dim, how)),
    ]
}
