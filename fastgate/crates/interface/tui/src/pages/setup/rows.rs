//! The table: its columns at each width, and the cells of a row.

use super::ability::Ability;
use super::parts::{self, Look, files, projects, storage, updates};
use super::{Place, Setup, Shelf, advice, detail, look, setting};
use crate::catalogue::Entry;
use crate::cx::{Cx, Width};
use crate::pages::{Column, Section};
use crate::theme::Role;
use crate::widgets::details::Button;
use crate::{fmt, say};
use fastgate_status::Switch;
use ratatui::text::{Line, Span};

/// A box for each section of the page, in its order. The first box of settings has the column
/// heads, and every box of settings has the same columns, so their values line up.
pub(super) fn sections(setup: &Setup, cx: &Cx<'_>) -> Vec<Section> {
    let widths = Widths::of(setup, cx);
    let first = setup.boxes.iter().position(|b| b.look == Look::Settings);
    let all = setup.boxes.iter().enumerate().map(|(at, boxed)| {
        let columns = match boxed.look {
            Look::Abilities => ability_columns(cx),
            Look::Settings => widths.columns(setup, cx),
            Look::Note => vec![Column::rest("")],
            Look::Disk => vec![Column::left("", storage::widest()), Column::rest("")],
            Look::Files => files::columns(setup, cx),
            Look::Projects => return projects::section(setup, cx, boxed.title.clone()),
            Look::Clean => vec![
                Column::left("", projects::actions_width()),
                Column::rest(""),
            ],
        };
        let head = Some(at) == first || boxed.look == Look::Files;
        // Each box has its title on its edge, which costs no row.
        Section::new(Some(boxed.title.clone()), head, columns)
    });
    all.collect()
}

fn ability_columns(cx: &Cx<'_>) -> Vec<Column> {
    let state = Column::left("State", 9);
    if cx.narrow() || cx.width == Width::Compact {
        return vec![state, Column::rest("What")];
    }
    vec![
        state,
        Column::left("What", 36),
        Column::rest("How, or why not"),
    ]
}

/// A row whose command turns it on has the button for it before why it is off. Without that
/// column it stands after the name where both fit, and the name says what the state alone hides.
fn ability_cells(cx: &Cx<'_>, a: &Ability, widths: &[u16]) -> Vec<Line<'static>> {
    let t = cx.theme;
    let button = a.repair().map(|_| Button::TurnOn.in_row(t));
    let gap = Span::raw("  ");
    let mut name = Line::raw(a.title.clone());
    if widths.len() > 2 {
        let mut how = Line::from(button.unwrap_or_default());
        if !how.spans.is_empty() {
            how.push_span(gap);
        }
        how.push_span(t.span(Role::Dim, a.how.clone()));
        return vec![state(cx, a.state), name, how];
    }
    let room = usize::from(widths.last().copied().unwrap_or(0));
    if a.waits.is_some() {
        name.push_span(Span::raw(", after a new login"));
    }
    let wide = |spans: &[Span<'_>]| spans.iter().map(Span::width).sum::<usize>();
    if let Some(button) = button.filter(|b| name.width() + 2 + wide(b) <= room) {
        name.push_span(gap);
        name.spans.extend(button);
    }
    vec![state(cx, a.state), name]
}

/// The widths of the settings' columns, worked out once over the page's settings and choices.
struct Widths {
    name: u16,
    here: u16,
    /// What fastgate recommends, on the machine's page.
    mark: Option<u16>,
    from: u16,
}

impl Widths {
    fn of(setup: &Setup, cx: &Cx<'_>) -> Self {
        let titles = setup.choices.iter().map(|c| fmt::cells(&c.title));
        // Until the choices are read, the theme's own row stands in, with its value.
        let stand_in = (setup.shelf == Shelf::Machine && setup.choices.is_empty())
            .then(|| fmt::cells(&look::value(cx)));
        let picks = setup.choices.iter().map(|c| fmt::cells(c.picked_label()));
        let picks = picks.chain(stand_in);
        let names = setup.entries.iter().map(|e| fmt::cells(name(setup, e)));
        let heres = setup.entries.iter().map(|e| here_cells(setup, cx, e));
        let updates = (setup.shelf == Shelf::Machine).then(|| updates::wants(cx));
        let updates = updates.into_iter().flatten();
        let names = names.chain(updates.clone().map(|(name, _)| name));
        let heres = heres.chain(updates.map(|(_, words)| words));
        let marks = setup
            .choices
            .iter()
            .map(|c| fmt::cells(&look::recommends(cx, c).content));
        let marks = marks.chain(
            setup
                .entries
                .iter()
                .map(|e| fmt::cells(&advice::span(cx, &advice::of(e), true).content)),
        );
        let froms = setup.entries.iter().map(|e| from_cells(setup, cx, e));
        Self {
            // A choice's title may take half of the list, so it reads whole.
            name: most(names.chain(titles)).clamp(12, (cx.list / 2).max(32)),
            // A page's own value may take a third of the list, so a list or a command reads whole.
            here: most(heres.chain(picks)).clamp(6, (cx.list / 3).max(24)),
            mark: (setup.shelf == Shelf::Machine).then(|| most(marks).clamp(11, 24)),
            from: most(froms).clamp(8, 28),
        }
    }

    /// The settings' columns: the name, the value in this page's file, whether fastgate
    /// recommends it, and what is in force with where from. The page that only shows has the
    /// value in force and where from.
    fn columns(&self, setup: &Setup, cx: &Cx<'_>) -> Vec<Column> {
        let layered = setup.shelf.layer().is_some();
        if cx.narrow() {
            let value = if layered { "Here" } else { "In force" };
            return vec![
                Column::rest("Setting"),
                Column::left(value, self.here.min(14)),
            ];
        }
        if !layered {
            // The value takes what is left, and where it comes from stands at the edge.
            return vec![
                Column::left("Setting", self.name),
                Column::rest("In force"),
                Column::left("From", self.from),
            ];
        }
        // The value in force keeps room to be read: the name gives way first, then the
        // recommendation, which the box of each choice still says.
        const REST: u16 = 12;
        let gaps = 2 + u16::from(self.mark.is_some());
        let fixed = |mark: u16| self.here + mark + gaps + REST;
        let mut mark = self.mark;
        let mut name = self
            .name
            .min(cx.list.saturating_sub(fixed(mark.unwrap_or(0))));
        if name < 12 {
            mark = None;
            name = self.name.min(cx.list.saturating_sub(fixed(0) - 1)).max(8);
        }
        let mut columns = vec![
            Column::left("Setting", name),
            Column::left("Here", self.here),
        ];
        columns.extend(mark.map(|mark| Column::left("Recommended", mark)));
        columns.push(Column::rest("In force, from"));
        columns
    }
}

/// A setting's name on this page.
fn name<'a>(setup: &Setup, entry: &'a Entry) -> &'a str {
    match updates::is_daily(setup.shelf, entry) {
        true => updates::DAILY,
        false => parts::name(entry),
    }
}

/// The most of these cells, as a width.
fn most(all: impl Iterator<Item = usize>) -> u16 {
    u16::try_from(all.max().unwrap_or(0)).unwrap_or(u16::MAX)
}

/// The cells of where the value in force comes from, with its mark.
fn from_cells(setup: &Setup, cx: &Cx<'_>, entry: &Entry) -> usize {
    let held = entry.in_force();
    let from = held.map_or(0, |h| fmt::cells(&setup.from(cx, &h)));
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
        Place::Ability(at) => ability_cells(cx, &setup.abilities[at], widths),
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
        Place::Choice(at) => choice_cells(setup, cx, at, widths),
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
        Place::Fact(_) | Place::Command(_) => storage::cells(cx, place),
        Place::Remote => vec![Line::from(t.span(Role::Dim, super::REMOTE))],
        Place::Quiet => vec![Line::from(t.span(Role::Dim, super::QUIET))],
        Place::Source(at) => files::cells(setup, cx, at, widths),
        Place::Look | Place::Install => updates::cells(cx, place, widths),
        // Their cells follow the columns, which the page's own `row` knows.
        Place::Project(_)
        | Place::ProjectSum
        | Place::NoProjects
        | Place::ChooseTemporary
        | Place::RemoveProjects => Vec::new(),
    }
}

/// A choice's row in the settings' columns: its title, its pick, whether fastgate recommends
/// it, and where the setting behind it comes from. A narrow list says the recommendation with
/// its sign beside the pick.
fn choice_cells(setup: &Setup, cx: &Cx<'_>, at: usize, widths: &[u16]) -> Vec<Line<'static>> {
    let t = cx.theme;
    let choice = &setup.choices[at];
    let title = Line::raw(choice.title.clone());
    let mut pick = Line::from(Span::styled(choice.picked_label().to_owned(), t.bold()));
    if widths.len() < 3 {
        if choice.picked == choice.recommended {
            pick.push_span(t.span(Role::Ok, " ✓"));
        }
        return vec![title, pick];
    }
    let room = usize::from(widths.last().copied().unwrap_or(0));
    // None is known until the settings are read, which can be after the choices, or fail.
    let behind = setup.behind.get(at).and_then(Option::as_ref);
    let force = behind.map(|e| force(setup, cx, e, room));
    let mut row = vec![title, pick];
    row.extend((widths.len() > 3).then(|| Line::from(look::recommends(cx, choice))));
    row.push(force.unwrap_or_default());
    row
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
    let (name, value) = match updates::is_daily(setup.shelf, entry) {
        true => (Line::raw(updates::DAILY), updates::switch(cx, entry)),
        false => (
            Line::from(t.span(role, parts::name(entry).to_owned())),
            Line::from(t.span(role, value)),
        ),
    };
    if widths.len() < 3 {
        return vec![name, value];
    }
    let room = usize::from(widths.last().copied().unwrap_or(0));
    let mut row = vec![name, value];
    let advised = || Line::from(advice::span(cx, &advice::of(entry), !set));
    row.extend((widths.len() > 3).then(advised));
    row.push(force(setup, cx, entry, room));
    row
}

/// The value in force and where from, with a mark when it wins over other places. Beside a
/// page's own value it is said in full, and a warning when something above wins over the file.
fn force(setup: &Setup, cx: &Cx<'_>, entry: &Entry, room: usize) -> Line<'static> {
    let t = cx.theme;
    let Some(held) = entry.in_force() else {
        return Line::from(t.span(Role::Dim, "unset"));
    };
    let from = setup.from(cx, &held);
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
