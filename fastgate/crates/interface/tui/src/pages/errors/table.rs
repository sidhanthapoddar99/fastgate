//! The columns and the cells of the list.

use super::row::Row;
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::model::causes::{file, state};
use crate::pages::{Column, Section, Size};
use crate::say;
use crate::theme::Role;
use crate::widgets::{dash, dotted};
use fastgate_status::FailureCause;
use ratatui::text::{Line, Span};

/// They are counted since the cause was first met, whatever the time range.
pub(super) const RUNS: &str = "Runs ever";

pub(super) fn sections(cx: &Cx<'_>, rows: &[Row], several: bool) -> Vec<Section> {
    let columns = columns(cx, rows, several);
    vec![Section::new(Some("Causes".into()), true, columns)]
}

/// The longest of `texts` and its sign, so none is cut, and not more than a third of the list.
fn widest(cx: &Cx<'_>, texts: impl Iterator<Item = String>) -> u16 {
    let longest = texts.map(|text| fmt::cells(&text)).max();
    let widest = u16::try_from(longest.unwrap_or(7) + 2).unwrap_or(u16::MAX);
    widest.clamp(9, (cx.list / 3).max(9))
}

/// What the test's name keeps at least, before the place takes cells from it, because it tells
/// one row from another: `create_returns_201` and most other short names.
const GIST: u16 = 18;
/// The kind of failure in the reader's word or two, the longest `over budget`.
const KIND: u16 = 11;
/// The place keeps at least this, a short target's name and its project's dot.
const LEAST: u16 = 11;

/// The place as wide as its longest needs, less what the test lacks of its `GIST`, down to
/// `LEAST`.
fn columns(cx: &Cx<'_>, rows: &[Row], several: bool) -> Vec<Column> {
    let places = rows.iter().map(|row| named(cx, row, several, row.target()));
    let wanted = widest(cx, places);
    let (signs, filed) = (signs(cx), filed(cx));
    let kind = kind_cells(rows);
    let test = rest(&laid(cx, (wanted, kind), (signs, filed)), cx.list);
    let short = GIST.saturating_sub(test);
    let place = wanted.saturating_sub(short).max(LEAST.min(wanted));
    laid(cx, (place, kind), (signs, filed))
}

/// The cells of the longest kind among `rows`, and of the column's name at least.
fn kind_cells(rows: &[Row]) -> u16 {
    let words = rows
        .iter()
        .map(|row| say::cause::cause(row.cause.newest()).kind.word());
    let longest = words.map(|w| fmt::cells(&w)).max().unwrap_or(0).max(4);
    u16::try_from(longest).unwrap_or(KIND).min(KIND)
}

/// The cells inside its box the list needs for its core columns: the state's sign, since when,
/// the kind, the test at its `GIST`, the place at its `LEAST` and when last. The detail stands
/// beside the list only where the list keeps them.
pub(super) fn least() -> u16 {
    let core = [
        Column::left("", 1),
        Column::left("Since", 9),
        Column::left("Kind", KIND),
        Column::left("Test", GIST),
        Column::left("Where", LEAST),
        Column::right("Last", 6),
    ];
    crate::shell::layout::needs(&core)
}

/// Whether the list says how a cause stands by its sign alone, which the detail then says in
/// words: beside the detail, or where the word would leave the test less than its `GIST` with
/// the place at its `LEAST`. When the cause was first met stays, because only the list says a
/// cause is new.
pub(super) fn signs(cx: &Cx<'_>) -> bool {
    cx.narrow() || rest(&laid(cx, (LEAST, KIND), (false, filed(cx))), cx.list) < GIST
}

/// Whether the list has the file and how often it was met: where both fit with the test at its
/// `GIST` and the place at its `LEAST`, because the test tells the rows apart and the detail has
/// the file.
pub(super) fn filed(cx: &Cx<'_>) -> bool {
    !cx.narrow()
        && cx.width != Width::Compact
        && rest(&laid(cx, (LEAST, KIND), (true, true)), cx.list) >= GIST
}

/// The columns with the place and the kind in their cells, the state as a sign or in words, and
/// the file and how often where `filed`.
fn laid(cx: &Cx<'_>, (place, kind): (u16, u16), (signs, filed): (bool, bool)) -> Vec<Column> {
    let mut columns = match signs {
        true => vec![Column::left("", 1)],
        false => vec![Column::left("Now", 12)],
    };
    columns.extend([
        Column::left("Since", 9),
        Column::left("Kind", kind),
        Column::rest("Test"),
        Column::left("Where", place),
    ]);
    if filed {
        let file = if cx.width == Width::Wide { 20 } else { 16 };
        columns.extend([Column::left("File", file), Column::right(RUNS, 9)]);
    }
    columns.push(Column::right("Last", 6));
    columns
}

/// The cells the column that takes the rest has.
fn rest(columns: &[Column], whole: u16) -> u16 {
    let widths = crate::shell::layout::widths(columns, whole);
    let rest = columns
        .iter()
        .zip(widths)
        .find(|(c, _)| c.size == Size::Rest);
    rest.map_or(0, |(_, cells)| cells)
}

pub(super) fn cells(cx: &Cx<'_>, row: &Row, widths: &[u16], several: bool) -> Vec<Line<'static>> {
    let t = cx.theme;
    let newest = row.cause.newest();
    let (sign, word, role) = state(row.cause.now());
    let [kind, test] = cause(cx, newest);
    let last = Line::raw(cx.facts.time.short(newest.last_ms));
    let now = match signs(cx) {
        true => t.span(role, sign),
        false => t.span(role, format!("{sign} {word}")),
    };
    let mut cells = vec![Line::from(now), since(cx, row), kind, test];
    let room = |at: usize| usize::from(widths.get(at).copied().unwrap_or_default());
    cells.push(place(cx, row, several, room(cells.len())));
    if filed(cx) {
        cells.extend(placed(row, (room(cells.len()), dash(t))));
    }
    cells.push(last);
    cells
}

/// `assertion` and `create_returns_201`: the kind of failure in the shared reader's word, and the
/// short name of the test it was met in. With no test kept, what went wrong stands in its place,
/// dim. The detail has the whole message.
fn cause(cx: &Cx<'_>, cause: &FailureCause) -> [Line<'static>; 2] {
    let t = cx.theme;
    let read = say::cause::cause(cause);
    let kind = Line::raw(read.kind.word());
    let test = match (cause.cases.first(), say::cause::said(&read)) {
        (Some(test), _) => Line::raw(say::cause::short_test(test).to_owned()),
        (None, Some(said)) => Line::from(t.span(Role::Dim, said)),
        (None, None) => Line::from(t.span(Role::Dim, "no reason was kept")),
    };
    [kind, test]
}

/// `fastgate-bdcd · api`: the project before the target only where the list shows more than one.
fn named(cx: &Cx<'_>, row: &Row, several: bool, target: String) -> String {
    match several {
        true => format!("{} · {target}", row.project(cx)),
        false => target,
    }
}

/// Where it lies, in `cells`: `harbor · api and 3 more`, `harbor · api +3`, then without the
/// project, its dot still telling it, down to `api`, so the target's name is the last to go.
fn place(cx: &Cx<'_>, row: &Row, several: bool, cells: usize) -> Line<'static> {
    let targets = row.targets();
    if !several {
        return Line::raw(say::fitting(&targets, cells));
    }
    let named = targets
        .iter()
        .take(2)
        .map(|t| named(cx, row, true, t.clone()));
    let places: Vec<String> = named.chain(targets.iter().cloned()).collect();
    let dot = Some(cx.theme.project(&row.cause.newest().project));
    dotted(dot, say::fitting(&places, cells.saturating_sub(2)))
}

/// Its file and how often it was met, for a list with room for them.
fn placed(row: &Row, (room, none): (usize, Span<'static>)) -> [Line<'static>; 2] {
    let file = match short(row, room) {
        Some(file) => Line::raw(file),
        None => Line::from(none),
    };
    let (runs, exact) = row.cause.runs();
    let more = if exact { "" } else { "+" };
    let runs = fmt::number(u64::from(runs));
    [file, Line::raw(format!("{runs}{more}"))]
}

/// When it was first met: the time of today, else the day.
pub(super) fn first(cx: &Cx<'_>, row: &Row) -> String {
    let (time, ms) = (&cx.facts.time, row.cause.earliest().first_ms);
    let day = match time.age(ms) {
        Some(0) => time.clock(ms),
        _ => time.date(ms),
    };
    day.unwrap_or_else(|| time.when(ms))
}

/// `new 13:12` when today is the first time, else the time or the day alone.
fn since(cx: &Cx<'_>, row: &Row) -> Line<'static> {
    let day = first(cx, row);
    if row.fresh {
        let new = Span::styled("new ", cx.theme.bold());
        return Line::from(vec![new, Span::raw(day)]);
    }
    Line::raw(day)
}

/// `tests/projects.rs:118`: the file and the line, with as many of its folders as fit. A file that
/// stops several targets can be broken in more lines than one, so it has none.
fn short(row: &Row, room: usize) -> Option<String> {
    let place = row.cause.newest().location.as_deref()?;
    let place = match row.cause.parts.len() {
        1 => say::cause::place(place),
        _ => file(place),
    };
    let folders = place.match_indices(['/', '\\']).map(|(at, _)| at + 1);
    let mut ends = std::iter::once(0).chain(folders).map(|at| &place[at..]);
    if let Some(fits) = ends.find(|end| fmt::cells(end) <= room) {
        return Some(fits.to_owned());
    }
    let name = place.rsplit(['/', '\\']).next().unwrap_or(place);
    let alone = name.rsplit_once(':').map_or(name, |(name, _)| name);
    Some(say::tail(alone, room))
}
