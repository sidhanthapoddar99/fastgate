//! A failure's message as a block of code, and the two values of a comparison one above the other
//! with where they first differ marked by a sign as well as a colour, so it reads without colour.

use crate::fmt;
use crate::theme::{Role, Theme};
use crate::widgets::{broken, plain, wrapped};
use fastgate_diag::cause::{Sides, lay};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

/// What stands before each line of a block of code.
const GUTTER: &str = "│ ";
/// What stands before the first line that differs, in a value too long for one line.
const DIFFERS: &str = "› ";

/// The lines in a block, each broken at words where it is wider than the block, never cut. A
/// broken line keeps the indent of its first piece, so a laid-out value keeps its shape.
pub(crate) fn block(t: &Theme, lines: &[String], width: u16) -> Vec<Line<'static>> {
    let room = width.saturating_sub(2);
    let gutter = |piece: String| Line::from(vec![t.span(Role::Dim, GUTTER), Span::raw(piece)]);
    lines
        .iter()
        .flat_map(|line| indented(t, line, room))
        .map(gutter)
        .collect()
}

/// One line in pieces of `width` cells, each after the line's own indent.
fn indented(t: &Theme, line: &str, width: u16) -> Vec<String> {
    let text = line.trim_start();
    let indent = &line[..line.len() - text.len()];
    let room = width.saturating_sub(u16::try_from(fmt::cells(indent)).unwrap_or(width));
    let pieces = wrapped(t, Role::Text, text, room.max(8));
    let pieces = pieces
        .into_iter()
        .map(|piece| format!("{indent}{}", plain(&piece.spans)));
    let pieces: Vec<String> = pieces.collect();
    match pieces.is_empty() {
        true => vec![String::new()],
        false => pieces,
    }
}

/// The two values, one above the other under their names.
pub(crate) fn compared(t: &Theme, sides: &Sides, width: u16) -> Vec<Line<'static>> {
    let names = sides.names.iter().map(|n| fmt::cells(n)).max().unwrap_or(0) + 2;
    let longest = sides
        .values
        .iter()
        .map(|v| fmt::cells(v))
        .max()
        .unwrap_or(0);
    match names + longest <= usize::from(width) {
        true => aligned(t, sides, (names, width)),
        false => laid(t, sides, width),
    }
}

/// Each value on its own line, the part from where they differ marked, and a sign under it.
fn aligned(t: &Theme, sides: &Sides, (names, width): (usize, u16)) -> Vec<Line<'static>> {
    let marked = t.style(Role::Bad).add_modifier(Modifier::UNDERLINED);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (name, value) in sides.names.iter().zip(&sides.values) {
        let at = sides.differs.map_or(value.len(), |at| byte_at(value, at));
        let name = format!("{name:names$}");
        lines.push(Line::from(vec![
            t.span(Role::Dim, name),
            Span::raw(value[..at].to_owned()),
            Span::styled(value[at..].to_owned(), marked),
        ]));
    }
    let under = match sides.differs {
        Some(at) => {
            let before = names + fmt::cells(&sides.values[0][..byte_at(&sides.values[0], at)]);
            let words = " first difference";
            let words = (before + 1 + words.len() <= usize::from(width)).then_some(words);
            vec![
                Span::raw(" ".repeat(before)),
                t.span(Role::Bad, "^"),
                t.span(Role::Dim, words.unwrap_or_default()),
            ]
        }
        None => vec![Span::raw(" ".repeat(names)), agree(t, sides)],
    };
    lines.push(Line::from(under));
    lines
}

/// Each value laid out under its name, with a sign before the first line that differs.
fn laid(t: &Theme, sides: &Sides, width: u16) -> Vec<Line<'static>> {
    let [left, right] = sides.values.each_ref().map(|v| lay(v));
    let differs = (0..left.len().max(right.len())).find(|at| left.get(*at) != right.get(*at));
    let mut lines = Vec::new();
    for (name, value) in sides.names.iter().zip([left, right]) {
        lines.push(Line::from(t.span(Role::Dim, name.clone())));
        for (at, line) in value.iter().enumerate() {
            let sign = match Some(at) == differs {
                true => t.span(Role::Bad, DIFFERS),
                false => t.span(Role::Dim, GUTTER),
            };
            let room = width.saturating_sub(2);
            for piece in broken(line, room) {
                lines.push(Line::from(vec![sign.clone(), Span::raw(piece)]));
            }
        }
    }
    if sides.differs.is_none() {
        lines.push(Line::from(agree(t, sides)));
    }
    lines
}

/// What two values that differ nowhere in what was kept come to. A cut value may go on
/// differently, so two cut values are never called equal.
fn agree(t: &Theme, sides: &Sides) -> Span<'static> {
    match sides.cut {
        true => t.span(
            Role::Dim,
            "equal as far as they were kept; the rest was cut",
        ),
        false => t.span(Role::Dim, "the two are equal"),
    }
}

/// The byte where the character at `at` starts, or the end.
fn byte_at(text: &str, at: usize) -> usize {
    text.char_indices()
        .nth(at)
        .map_or(text.len(), |(byte, _)| byte)
}
