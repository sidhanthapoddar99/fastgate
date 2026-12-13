//! The table: its columns at each width, and the cells of a row.

use super::ability::Ability;
use super::{Place, Setup, detail, look, setting, warning};
use crate::cx::{Cx, Gap, Width};
use crate::pages::{Column, Section};
use crate::say;
use crate::theme::Role;
use fastgate_status::{ConfigRow, ConfigView, Switch};
use ratatui::text::Line;

fn section(title: Option<&str>, head: bool, columns: Vec<Column>) -> Section {
    Section::new(title.map(str::to_owned), head, columns)
}

/// The abilities, the theme, what is wrong with the settings, and the settings.
pub(super) fn sections(setup: &Setup, cx: &Cx<'_>) -> Vec<Section> {
    let [abilities, theme, settings] = columns(cx.width);
    let problem = setup.gap.as_ref().map(|gap| detail::missing(gap).0);
    let problem = problem.unwrap_or("The settings have a problem");
    // A small screen has no row to spare for a title that the heads can say.
    let full = |title: &'static str| (cx.width > Width::Compact).then_some(title);
    vec![
        section(full("What this machine can do"), false, abilities),
        section(full("Look"), false, theme),
        section(Some(problem), false, vec![Column::rest("")]),
        section(
            full("Settings in force, changed ones first"),
            true,
            settings,
        ),
    ]
}

fn columns(width: Width) -> [Vec<Column>; 3] {
    let (state, name) = (Column::left("State", 9), Column::left("", 9));
    let place = Column::rest("Set in");
    if width == Width::Compact {
        let first = Column::left("Setting, changed ones first", 30);
        let settings = vec![first, Column::left("Value", 15), place];
        return [
            vec![state, Column::rest("What")],
            vec![name, Column::rest("")],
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
        Place::Folded => vec![state(cx, Switch::On), Line::raw(names_of(&setup.abilities))],
        Place::Theme => look::cells(cx, widths.len()),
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

/// `3 more: …` after a row, `5: …` alone.
fn names_of(abilities: &[Ability]) -> String {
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
    format!("{}{more}: {}", on.len(), on.join(", "))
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
    let place = say::tail(&setting::place(cx, config, row), room(2));
    [row.key.clone(), value, place]
        .map(|text| Line::from(cx.theme.span(role, text)))
        .into()
}
