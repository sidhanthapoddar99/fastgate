//! Writes a document the way the samples of the skill look: short values on one line, a line of its
//! own for each setting else, and an empty line around the larger parts.

use super::quote::quoted;
use super::{Comment, Field, Item, Map, Shape, Yaml};
use std::fmt::Write as _;

/// The longest line that a list or a map may fill. A command stays on one line at any length.
const WIDTH: usize = 100;

/// The text of a file: `header` as comment lines, an empty line, the settings or the list.
pub fn document(header: &[String], body: &Yaml) -> String {
    let mut out = String::new();
    comments(&mut out, header, 0);
    if !header.is_empty() && !body.is_empty() {
        out.push('\n');
    }
    match body {
        Yaml::Map(map) => fields(&mut out, map, 0, true),
        Yaml::List(items) => list(&mut out, items, 0),
        _ => {}
    }
    out
}

fn comments(out: &mut String, lines: &[String], indent: usize) {
    for line in lines {
        let line = format!("{:indent$}# {line}", "");
        out.push_str(line.trim_end());
        out.push('\n');
    }
}

/// `first`: the first setting starts on a new line; it does not follow the `- ` of a list.
fn fields(out: &mut String, map: &Map, indent: usize, first: bool) {
    let mut before = None;
    for (at, field) in map.fields.iter().enumerate() {
        if before.is_some_and(|before| roomy(before) || roomy(&field.value)) {
            out.push('\n');
        }
        before = Some(&field.value);
        if at > 0 || first {
            comments(out, &field.comment.above, indent);
            let _ = write!(out, "{:indent$}", "");
        }
        setting(out, field, indent);
    }
}

fn roomy(value: &Yaml) -> bool {
    matches!(value, Yaml::Map(map) if map.shape == Shape::Open)
}

fn setting(out: &mut String, field: &Field, indent: usize) {
    let key = quoted(&field.key);
    let _ = write!(out, "{key}:");
    let room = WIDTH.saturating_sub(indent + key.len() + 2);
    if let Some(text) = one_line(&field.value, room) {
        let _ = write!(out, " {text}");
        return beside(out, &field.comment);
    }
    beside(out, &field.comment);
    match &field.value {
        Yaml::Map(map) => fields(out, map, indent + 2, true),
        Yaml::List(items) => list(out, items, indent + 2),
        _ => {}
    }
}

/// Ends the line, with the comment that stands beside the setting.
fn beside(out: &mut String, comment: &Comment) {
    if let Some(text) = &comment.beside {
        let _ = write!(out, "  # {text}");
    }
    out.push('\n');
}

fn list(out: &mut String, items: &[Item], indent: usize) {
    for item in items {
        comments(out, &item.comment.above, indent);
        let _ = write!(out, "{:indent$}- ", "");
        match &item.value {
            Yaml::Map(map) if !map.is_empty() => {
                if let [field] = map.fields.as_slice() {
                    let mut field = field.clone();
                    field.comment.join(item.comment.beside.clone().into());
                    setting(out, &field, indent + 2);
                } else {
                    fields(out, map, indent + 2, false);
                }
            }
            value => {
                out.push_str(&one_line(value, usize::MAX).unwrap_or_default());
                beside(out, &item.comment);
            }
        }
    }
}

/// The value on one line, unless a comment, its shape or its length needs more.
fn one_line(value: &Yaml, room: usize) -> Option<String> {
    let text = match value {
        Yaml::Bool(on) => return Some(on.to_string()),
        Yaml::Number(number) => return Some(number.to_string()),
        Yaml::Text(text) => return Some(quoted(text)),
        Yaml::Words(words) => {
            let words: Vec<_> = words.iter().map(|word| quoted(word)).collect();
            return Some(format!("[{}]", words.join(", ")));
        }
        Yaml::List(items) => {
            let short = |item: &Item| {
                let nested = matches!(item.value, Yaml::Words(_) | Yaml::List(_) | Yaml::Map(_));
                (item.comment.is_empty() && !nested).then(|| one_line(&item.value, room))?
            };
            let items: Vec<_> = items.iter().map(short).collect::<Option<_>>()?;
            format!("[{}]", items.join(", "))
        }
        Yaml::Map(map) if map.is_empty() => return Some("{}".to_owned()),
        Yaml::Map(map) => {
            if map.shape != Shape::Short {
                return None;
            }
            let short = |field: &Field| {
                let text = field
                    .comment
                    .is_empty()
                    .then(|| one_line(&field.value, room))??;
                Some(format!("{}: {text}", quoted(&field.key)))
            };
            let fields: Vec<_> = map.fields.iter().map(short).collect::<Option<_>>()?;
            format!("{{ {} }}", fields.join(", "))
        }
    };
    (text.len() <= room).then_some(text)
}
