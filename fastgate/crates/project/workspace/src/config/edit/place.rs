//! Where a new value goes, and what has to go for one that is taken out.

use super::places::{Field, Held, Place};
use super::{ByHand, Splice, entry, list, newline, written, yaml};
use crate::config::form::yaml::{Map, Yaml};
use serde_json::Value as Json;
use std::ops::Range;

/// The spaces that each level of a new map stands in.
const STEP: usize = 2;

/// What gives the setting at `path` the value `to`, in place or in a new line.
pub(super) fn set(
    text: &str,
    root: Option<&Place>,
    path: &[&str],
    to: &Json,
) -> Result<Vec<Splice>, ByHand> {
    let Some(root) = root else {
        return Ok(vec![last(text, None, path, to)]);
    };
    let (mut here, mut line) = (root, root.line);
    for (depth, step) in path.iter().enumerate() {
        let Held::Map { flow, fields } = &here.held else {
            let name = path[..depth].join(".");
            return Err(ByHand::at(line, format!("`{name}` holds no settings")));
        };
        let Some(field) = fields.iter().find(|field| field.name == *step) else {
            let rest = &path[depth..];
            return match (flow, fields.last()) {
                (true, _) => in_brackets(text, here, fields.is_empty(), rest, to),
                (false, tail) if depth == 0 => Ok(vec![last(text, tail, rest, to)]),
                (false, _) => Ok(vec![below(text, fields, rest, to)]),
            };
        };
        if depth + 1 == path.len() {
            return swapped(text, field, to);
        }
        (here, line) = (&field.value, field.line);
    }
    Err(ByHand::at(line, "a setting needs a name"))
}

/// The value of `field` in place. The comment beside it stays in its column.
fn swapped(text: &str, field: &Field, to: &Json) -> Result<Vec<Splice>, ByHand> {
    let old = &field.value;
    match (&old.held, to) {
        (Held::Map { .. }, _) => {
            let why = format!("`{}` holds settings of its own, not a value", field.name);
            return Err(ByHand::at(field.line, why));
        }
        (Held::List { flow: false, items }, Json::Array(new)) => {
            return list::changed(text, field, items, new);
        }
        _ => {}
    }
    if matches!(old.held, Held::One(Json::Null)) || !on_one_line(text, field.start..old.end) {
        let name = &field.name;
        let why = format!("the value of `{name}` stands on several lines, or there is none");
        return Err(ByHand::at(field.line, why));
    }
    let with = written(to);
    let rest = &text[old.end..line_of(text, old.end).end];
    let gap = rest.len() - rest.trim_start_matches(' ').len();
    let Some(_) = rest[gap..].strip_prefix('#') else {
        let at = old.start..old.end;
        return Ok(vec![Splice { at, with }]);
    };
    let column = text[old.start..old.end].chars().count() + gap;
    let gap_now = column
        .saturating_sub(with.chars().count())
        .max(gap.min(STEP));
    Ok(vec![Splice {
        at: old.start..old.end + gap,
        with: format!("{with}{:gap_now$}", ""),
    }])
}

/// One more setting in a map with brackets.
fn in_brackets(
    text: &str,
    map: &Place,
    empty: bool,
    path: &[&str],
    to: &Json,
) -> Result<Vec<Splice>, ByHand> {
    if !on_one_line(text, map.start..map.end) {
        let why = "the brackets go over several lines";
        return Err(ByHand::at(map.line, why));
    }
    let (first, rest) = path.split_first().unwrap_or((&"", &[]));
    let inner = rest.iter().rev().fold(yaml(to), |value, name| {
        let mut map = Map::default();
        map.put(name, value);
        Yaml::Map(map)
    });
    let new = entry(first, inner);
    let whole = &text[map.start..map.end - 1];
    let end = map.start + whole.trim_end().len();
    let (at, with) = match empty {
        true => (map.start..map.end, format!("{{ {new} }}")),
        false => (end..end, format!(", {new}")),
    };
    Ok(vec![Splice { at, with }])
}

/// A new setting below the last one of a map with a line for each.
fn below(text: &str, fields: &[Field], path: &[&str], to: &Json) -> Splice {
    let (first, last) = (&fields[0], &fields[fields.len() - 1]);
    let start = line_of(text, first.start).start;
    let indent = text[start..first.start].chars().count();
    let at = line_of(text, last.value.end).end;
    Splice {
        at: at..at,
        with: lines(path, to, indent, newline(text)),
    }
}

/// A new setting at the end of the file, below every comment there. A group of settings gets an
/// empty line above it.
fn last(text: &str, tail: Option<&Field>, path: &[&str], to: &Json) -> Splice {
    let follows = tail.is_some_and(|tail| {
        let ends = line_of(text, tail.value.end).end == text.len();
        path.len() == 1 && ends && on_one_line(text, tail.start..tail.value.end)
    });
    let newline = newline(text);
    let blank = format!("{newline}{newline}");
    let gap = match text.is_empty() || follows || text.ends_with(&blank) {
        true => "",
        false => newline,
    };
    let at = text.len()..text.len();
    let with = format!("{gap}{}", lines(path, to, 0, newline));
    Splice { at, with }
}

/// A line for each name on the way, and one for the value.
fn lines(path: &[&str], to: &Json, indent: usize, newline: &str) -> String {
    let mut out = String::new();
    for (depth, name) in path.iter().enumerate() {
        let line = match depth + 1 == path.len() {
            true => entry(name, yaml(to)),
            false => entry(name, "x".into()).trim_end_matches(" x").to_owned(),
        };
        let indent = indent + depth * STEP;
        out.push_str(&format!("{:indent$}{line}{newline}", ""));
    }
    out
}

/// What takes the setting at `path` out, with each map that it leaves empty.
pub(super) fn removed(
    text: &str,
    root: Option<&Place>,
    path: &[&str],
) -> Result<Vec<Splice>, ByHand> {
    let mut way: Vec<(&Place, usize)> = Vec::new();
    let mut here = root;
    for step in path {
        let Some(map) = here else {
            return Ok(Vec::new());
        };
        let Held::Map { fields, .. } = &map.held else {
            return Ok(Vec::new());
        };
        let Some(at) = fields.iter().position(|field| field.name == *step) else {
            return Ok(Vec::new());
        };
        way.push((map, at));
        here = Some(&fields[at].value);
    }
    let count = |(map, _): &(&Place, usize)| match &map.held {
        Held::Map { fields, .. } => fields.len(),
        _ => 0,
    };
    // The highest map that keeps something, or the file itself.
    let top = way.iter().rposition(|step| count(step) > 1).unwrap_or(0);
    let Held::Map { flow, fields } = &way[top].0.held else {
        return Ok(Vec::new());
    };
    if *flow {
        return from_brackets(text, way[top].0, fields, way[top].1);
    }
    let mut gone = Vec::new();
    for (depth, (map, at)) in way.iter().enumerate().skip(top) {
        let Held::Map {
            flow: false,
            fields,
        } = &map.held
        else {
            break;
        };
        let field = &fields[*at];
        let line = line_of(text, field.start);
        if !text[line.start..field.start].trim().is_empty() {
            return Err(ByHand::at(
                field.line,
                "the setting does not start its line",
            ));
        }
        // A map with lines of its own goes key by key, so the comments between them stay.
        let end = match &field.value.held {
            Held::Map { flow: false, .. } if depth + 1 < path.len() => line.end,
            _ => line_of(text, field.value.end).end,
        };
        gone.push(line.start..end);
    }
    if top == 0 && gone.windows(2).all(|two| two[0].end == two[1].start) {
        let whole = gone[0].start..gone[gone.len() - 1].end;
        gone = vec![with_its_gap(text, whole)];
    }
    let empty = |at| Splice {
        at,
        with: String::new(),
    };
    Ok(gone.into_iter().map(empty).collect())
}

/// One setting less in a map with brackets.
fn from_brackets(
    text: &str,
    map: &Place,
    fields: &[Field],
    at: usize,
) -> Result<Vec<Splice>, ByHand> {
    if !on_one_line(text, map.start..map.end) {
        return Err(ByHand::at(map.line, "the brackets go over several lines"));
    }
    let field = &fields[at];
    let (at, with) = match (fields.get(at + 1), at.checked_sub(1)) {
        (Some(next), _) => (field.start..next.start, ""),
        (None, Some(before)) => (fields[before].value.end..field.value.end, ""),
        (None, None) => (map.start..map.end, "{}"),
    };
    let with = with.to_owned();
    Ok(vec![Splice { at, with }])
}

/// `gone` with one of the two empty lines that would meet, or the one that would end the file.
fn with_its_gap(text: &str, gone: Range<usize>) -> Range<usize> {
    let newline = newline(text);
    let (above, below) = (&text[..gone.start], &text[gone.end..]);
    let blank_above = above.ends_with(&format!("{newline}{newline}"));
    if below.starts_with(newline) && (above.is_empty() || blank_above) {
        gone.start..gone.end + newline.len()
    } else if below.is_empty() && blank_above {
        gone.start - newline.len()..gone.end
    } else {
        gone
    }
}

/// The line of the last key on the way to `path` that is there.
pub(super) fn nearest_line(root: &Place, path: &[&str]) -> usize {
    let (mut here, mut line) = (root, root.line);
    for step in path {
        let Held::Map { fields, .. } = &here.held else {
            break;
        };
        let Some(field) = fields.iter().find(|field| field.name == *step) else {
            break;
        };
        (here, line) = (&field.value, field.line);
    }
    line
}

/// The whole line around `at`, with its end.
pub(super) fn line_of(text: &str, at: usize) -> Range<usize> {
    let start = text[..at].rfind('\n').map_or(0, |end| end + 1);
    let end = text[at..].find('\n').map_or(text.len(), |end| at + end + 1);
    start..end
}

/// The place right behind the colon of a key.
pub(super) fn behind_colon(text: &str, field: &Field) -> Result<usize, ByHand> {
    let colon = text[field.end..].find(':');
    let colon = colon.ok_or_else(|| ByHand::at(field.line, "the key has no colon"))?;
    Ok(field.end + colon + 1)
}

fn on_one_line(text: &str, at: Range<usize>) -> bool {
    !text[at].contains('\n')
}
