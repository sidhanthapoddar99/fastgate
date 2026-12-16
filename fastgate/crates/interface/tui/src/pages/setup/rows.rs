//! The table: its columns at each width, and the cells of a row.

use super::ability::Ability;
use super::{Place, Setup, detail, look, setting};
use crate::catalogue::Entry;
use crate::cx::{Cx, Width};
use crate::pages::{Column, Section};
use crate::theme::Role;
use crate::{fmt, say};
use fastgate_status::Switch;
use ratatui::text::Line;

fn section(title: Option<&str>, head: bool, columns: Vec<Column>) -> Section {
    Section::new(title.map(str::to_owned), head, columns)
}

/// The abilities, setup's choices, why there are no settings, and a box for each group of
/// settings, the first with the column heads.
pub(super) fn sections(setup: &Setup, cx: &Cx<'_>) -> Vec<Section> {
    let [abilities, theme] = columns(cx);
    let said = match (setup.said_words().0, setup.problems.is_empty()) {
        ("", false) => "Some settings could not be read",
        (title, _) => title,
    };
    // Each box has its title on its edge, which costs no row.
    let mut all = vec![
        section(Some("Abilities"), false, abilities),
        section(Some(look::section(setup)), false, theme),
        section(Some(said), false, vec![Column::rest("")]),
    ];
    for (at, group) in setup.groups.iter().enumerate() {
        let title = setting::title(group);
        all.push(section(Some(&title), at == 0, entry_columns(setup, cx)));
    }
    all
}

fn columns(cx: &Cx<'_>) -> [Vec<Column>; 2] {
    let state = Column::left("State", 9);
    if cx.narrow() || cx.width == Width::Compact {
        // The box's title names the theme, so its row is the value and the sample alone.
        return [vec![state, Column::rest("What")], vec![Column::rest("")]];
    }
    [
        vec![
            state,
            Column::left("What", 36),
            Column::rest("How, or why not"),
        ],
        vec![Column::left("", 9), Column::left("", 36), Column::rest("")],
    ]
}

/// The settings' columns: the name, the value in this page's file, and what is in force with
/// where from. The page that only shows has the value in force and where from.
fn entry_columns(setup: &Setup, cx: &Cx<'_>) -> Vec<Column> {
    let name = widest(setup, |e| fmt::cells(setting::short(e))).clamp(12, 32);
    // A page's own value may take a third of the list, so a list or a command reads whole.
    let here = widest(setup, |e| here_cells(setup, cx, e)).clamp(6, (cx.list / 3).max(24));
    let layered = setup.shelf.layer().is_some();
    if cx.narrow() {
        let value = if layered { "Here" } else { "In force" };
        return vec![Column::rest("Setting"), Column::left(value, here.min(14))];
    }
    match layered {
        true => vec![
            Column::left("Setting", name),
            Column::left("Here", here),
            Column::rest("In force, from"),
        ],
        // The value takes what is left, and where it comes from stands at the edge.
        false => vec![
            Column::left("Setting", name),
            Column::rest("In force"),
            Column::left(
                "From",
                widest(setup, |e| from_cells(setup, cx, e)).clamp(8, 28),
            ),
        ],
    }
}

/// The cells of the widest of the page's settings by `cells`.
fn widest(setup: &Setup, cells: impl Fn(&Entry) -> usize) -> u16 {
    let most = setup.entries.iter().map(cells).max().unwrap_or(0);
    u16::try_from(most).unwrap_or(u16::MAX)
}

/// The cells of where the value in force comes from, with its mark.
fn from_cells(setup: &Setup, cx: &Cx<'_>, entry: &Entry) -> usize {
    let held = entry.in_force();
    let from = held.map_or(0, |h| {
        fmt::cells(&setting::from(cx, setup.root.as_deref(), &h))
    });
    let mark = match setting::overridden(entry) {
        0 => 0,
        n => 3 + n.to_string().len(),
    };
    from + mark
}

fn here_cells(setup: &Setup, cx: &Cx<'_>, entry: &Entry) -> usize {
    fmt::cells(&here(setup, cx, entry).0)
}

/// The value in the second column: this page's file's, or the one in force, and whether someone
/// set it.
fn here(setup: &Setup, cx: &Cx<'_>, entry: &Entry) -> (String, bool) {
    let root = setup.root.as_deref();
    let Some(layer) = setup.shelf.layer() else {
        let force = entry.in_force();
        let value = force.map(|held| crate::catalogue::readable(&entry.key, &held.value));
        return (
            value.unwrap_or_else(|| "unset".into()),
            setting::is_set(entry),
        );
    };
    if !setting::editable(entry) {
        let value = entry
            .at(layer)
            .map(|h| crate::catalogue::readable(&entry.key, &h.value));
        let edit = setting::elsewhere(cx, root, entry, layer);
        return (value.map_or(edit.clone(), |v| format!("{v}, {edit}")), true);
    }
    match entry.at(layer) {
        Some(held) => (crate::catalogue::readable(&entry.key, &held.value), true),
        None => ("·".into(), false),
    }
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
        Place::Said => {
            let (said, why) = (setup.said.as_ref(), setup.said_words().1);
            vec![Line::from(match said {
                Some(super::Said::Failed(_)) => t.span(Role::Warn, format!("! {why}")),
                _ => t.span(Role::Dim, why),
            })]
        }
        Place::Problem(at) => {
            let text = format!("! {}", setup.problems[at]);
            vec![Line::from(t.span(Role::Warn, text))]
        }
        Place::Entry(at) => entry_cells(setup, cx, &setup.entries[at], widths),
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

fn entry_cells(setup: &Setup, cx: &Cx<'_>, entry: &Entry, widths: &[u16]) -> Vec<Line<'static>> {
    let t = cx.theme;
    let (value, set) = here(setup, cx, entry);
    // What nobody changed steps back, so the changes stand out.
    let role = if set { Role::Text } else { Role::Dim };
    let name = Line::from(t.span(role, setting::short(entry).to_owned()));
    let value = Line::from(t.span(role, value));
    if widths.len() < 3 {
        return vec![name, value];
    }
    let room = usize::from(widths[2]);
    vec![name, value, force(setup, cx, entry, room)]
}

/// The value in force and where from, with a mark when it wins over other places. Beside a
/// page's own value it is said in full, and a warning when something above wins over the file.
fn force(setup: &Setup, cx: &Cx<'_>, entry: &Entry, room: usize) -> Line<'static> {
    let t = cx.theme;
    let root = setup.root.as_deref();
    let Some(held) = entry.in_force() else {
        return Line::from(t.span(Role::Dim, "unset"));
    };
    let from = setting::from(cx, root, &held);
    let value = crate::catalogue::readable(&entry.key, &held.value);
    let layer = setup.shelf.layer();
    let mark = match setting::overridden(entry) {
        0 => String::new(),
        n => format!("  +{n}"),
    };
    let Some(layer) = layer else {
        let role = if setting::is_set(entry) {
            Role::Text
        } else {
            Role::Dim
        };
        let line = vec![t.span(role, from), t.span(Role::Dim, mark)];
        return Line::from(line);
    };
    let wins = entry.at(layer).is_some() && held.from != crate::catalogue::From::Layer(layer);
    let text = say::tail(
        &format!("{value}  {from}"),
        room.saturating_sub(mark.len() + 2),
    );
    match wins {
        true => Line::from(vec![
            t.span(Role::Warn, format!("! {text}")),
            t.span(Role::Dim, mark),
        ]),
        false => Line::from(vec![t.span(Role::Dim, text), t.span(Role::Dim, mark)]),
    }
}
