//! The table: its columns at each width, and the cells of a row.

use super::ability::Ability;
use super::{Place, Setup, detail, look, setting, warning};
use crate::cx::{Cx, Gap, Width};
use crate::pages::{Column, Section};
use crate::theme::Role;
use crate::{fmt, say};
use fastgate_status::{ConfigRow, ConfigView, Switch};
use ratatui::text::Line;

fn section(title: Option<&str>, head: bool, columns: Vec<Column>) -> Section {
    Section::new(title.map(str::to_owned), head, columns)
}

/// The abilities, the theme, what is wrong with the settings, and the settings.
pub(super) fn sections(setup: &Setup, cx: &Cx<'_>) -> Vec<Section> {
    let [abilities, theme, settings] = columns(setup, cx);
    let problem = setup.gap.as_ref().map(|gap| detail::missing(gap).0);
    let problem = problem.unwrap_or("The settings have a problem");
    // Each box has its title on its edge, which costs no row.
    vec![
        section(Some("Abilities"), false, abilities),
        section(Some(look::section(setup)), false, theme),
        section(Some(problem), false, vec![Column::rest("")]),
        section(Some("Config"), true, settings),
    ]
}

fn columns(setup: &Setup, cx: &Cx<'_>) -> [Vec<Column>; 3] {
    let width = cx.width;
    let (state, name) = (Column::left("State", 9), Column::left("", 9));
    let place = Column::rest("Set in");
    if cx.narrow() {
        // Where a setting is set, and how an ability works, the detail says.
        let settings = vec![
            Column::rest("Setting, changed ones first"),
            Column::left("Value", value_room(setup, cx)),
        ];
        // The box's title names the theme, so its row is the value and the sample alone.
        return [
            vec![state, Column::rest("What")],
            vec![Column::rest("")],
            settings,
        ];
    }
    if width == Width::Compact {
        // The names and the values as wide as they are, so where it is set gets what is left.
        let (key, value) = (
            widest(setup, Key).min(38),
            widest(setup, Value).clamp(5, 15),
        );
        let first = Column::left("Setting, changed ones first", key.max(27));
        let settings = vec![first, Column::left("Value", value), place];
        return [
            vec![state, Column::rest("What")],
            vec![Column::rest("")],
            settings,
        ];
    }
    let how = Column::rest("How, or why not");
    let value = if width == Width::Wide { 45 } else { 25 };
    [
        vec![state, Column::left("What", 36), how],
        vec![name, Column::left("", 36), Column::rest("")],
        vec![
            Column::left("Setting", 38),
            Column::left("Value", value),
            place,
        ],
    ]
}

/// The value column beside a narrow list: as wide as the longest value, unless the names need
/// the room, and never under a short value's width. The detail shows a value in full.
fn value_room(setup: &Setup, cx: &Cx<'_>) -> u16 {
    const LEAST: u16 = 8;
    let value = widest(setup, Value);
    let left = cx.list.saturating_sub(widest(setup, Key) + 1);
    value.min(left.max(LEAST)).max(5)
}

#[derive(Clone, Copy)]
enum Part {
    Key,
    Value,
}
use Part::{Key, Value};

/// The cells of the widest name or value among the settings.
fn widest(setup: &Setup, part: Part) -> u16 {
    let cells = |row: &ConfigRow| match part {
        Key => fmt::cells(&row.key),
        Value => fmt::cells(&setting::value(row)),
    };
    let most = setup.settings.iter().map(cells).max().unwrap_or(0);
    u16::try_from(most).unwrap_or(u16::MAX)
}

pub(super) fn cells(
    setup: &Setup,
    cx: &Cx<'_>,
    place: Place,
    widths: &[u16],
) -> Vec<Line<'static>> {
    let t = cx.theme;
    match place {
        Place::Ability(at) => {
            let a = &setup.abilities[at];
            let mut row = vec![state(cx, a.state), Line::raw(a.title.clone())];
            if widths.len() > 2 {
                row.push(Line::from(t.span(Role::Dim, a.how.clone())));
            }
            row
        }
        Place::Folded => {
            let room = usize::from(widths.get(1).copied().unwrap_or(u16::MAX));
            vec![
                state(cx, Switch::On),
                Line::raw(names_of(&setup.abilities, room)),
            ]
        }
        Place::Theme => {
            let room = usize::from(widths.last().copied().unwrap_or(0));
            look::cells(cx, widths.len(), room)
        }
        Place::Choice(at) => {
            let widest = setup.choices.iter().map(|c| crate::fmt::cells(&c.title));
            let titles = widest.max().unwrap_or(0);
            look::choice_cells(cx, &setup.choices[at], widths, titles)
        }
        Place::Offer => look::offer_cells(cx, widths.len()),
        Place::Warning(at) => {
            let text = format!("! {}", warning(cx, at).unwrap_or_default());
            vec![Line::from(t.span(Role::Warn, text))]
        }
        Place::Missing => {
            // The section's title says what is missing.
            let why = setup.missing().1;
            vec![Line::from(match setup.gap {
                Some(Gap::Unknown(_)) => t.span(Role::Warn, format!("! {why}")),
                _ => t.span(Role::Dim, why),
            })]
        }
        Place::Setting(at) => setup
            .setting(cx, at)
            .map_or_else(Vec::new, |(config, row)| {
                setting_cells(cx, config, row, widths)
            }),
    }
}

/// `3 more: …` after a row, `5: …` alone, or `3 more are on` where the names have no room.
fn names_of(abilities: &[Ability], room: usize) -> String {
    let on: Vec<&str> = abilities
        .iter()
        .filter(|a| a.state == Switch::On)
        .map(|a| a.short.as_str())
        .collect();
    let more = if on.len() < abilities.len() {
        " more"
    } else {
        ""
    };
    let texts = [
        format!("{}{more}: {}", on.len(), on.join(", ")),
        format!("{}{more} are on", on.len()),
    ];
    say::fitting(&texts, room)
}

fn state(cx: &Cx<'_>, state: Switch) -> Line<'static> {
    let t = cx.theme;
    let (sign, role) = match state {
        Switch::On => ("✓ ", Role::Ok),
        Switch::Off => ("! ", Role::Warn),
        Switch::Unknown => ("? ", Role::Dim),
    };
    let word = if state == Switch::Unknown {
        Role::Dim
    } else {
        Role::Text
    };
    Line::from(vec![t.span(role, sign), t.span(word, detail::word(state))])
}

fn setting_cells(
    cx: &Cx<'_>,
    config: &ConfigView,
    row: &ConfigRow,
    widths: &[u16],
) -> Vec<Line<'static>> {
    let room = |at: usize| usize::from(widths.get(at).copied().unwrap_or(0));
    // What nobody changed steps back, so the changes stand out.
    let role = if setting::changed(row) {
        Role::Text
    } else {
        Role::Dim
    };
    let mut value = setting::value(row);
    if value.len() > room(1) && value.starts_with("hidden") {
        value = "hidden".into();
    }
    let line = |text: String| Line::from(cx.theme.span(role, text));
    if widths.len() < 3 {
        return vec![line(row.key.clone()), line(value)];
    }
    let place = say::tail(&setting::place(cx, config, row), room(2));
    vec![line(row.key.clone()), line(value), line(place)]
}
