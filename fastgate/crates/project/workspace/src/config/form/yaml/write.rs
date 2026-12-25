//! Writes a document the way the samples of the skill look: short values on one line, a line of its
//! own for each setting else, and an empty line around the larger parts.

use super::quote::quoted;
use super::{Field, Map, Shape, Yaml};
use std::fmt::Write as _;

/// The longest line that a list or a map may fill. A command stays on one line at any length.
const WIDTH: usize = 100;

/// The text of a file: `header` as comment lines, an empty line, the settings.
pub fn document(header: &[String], body: &Map) -> String {
    let mut out = String::new();
    for line in header {
        out.push_str(format!("# {line}").trim_end());
        out.push('\n');
    }
    if !header.is_empty() && !body.is_empty() {
        out.push('\n');
    }
    fields(&mut out, body, 0);
    out
}

fn fields(out: &mut String, map: &Map, indent: usize) {
    let mut before = None;
    for field in &map.fields {
        if before.is_some_and(|before| roomy(before) || roomy(&field.value)) {
            out.push('\n');
        }
        before = Some(&field.value);
        let _ = write!(out, "{:indent$}", "");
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
    let short = one_line(&field.value, room);
    if let Some(text) = &short {
        let _ = write!(out, " {text}");
    }
    if let Some(text) = &field.comment {
        let _ = write!(out, "  # {text}");
    }
    out.push('\n');
    match &field.value {
        Yaml::Map(map) if short.is_none() => fields(out, map, indent + 2),
        Yaml::List(items) if short.is_none() => list(out, items, indent + 2),
        _ => {}
    }
}

fn list(out: &mut String, items: &[String], indent: usize) {
    for item in items {
        let _ = writeln!(out, "{:indent$}- {}", "", quoted(item));
    }
}

/// The value on one line, unless a comment, its shape or its length needs more.
fn one_line(value: &Yaml, room: usize) -> Option<String> {
    let text = match value {
        Yaml::Bool(on) => return Some(on.to_string()),
        Yaml::Number(number) => return Some(number.to_string()),
        Yaml::Text(text) => return Some(quoted(text)),
        Yaml::Words(words) => return Some(in_brackets(words)),
        Yaml::List(items) => in_brackets(items),
        Yaml::Map(map) if map.is_empty() => return Some("{}".to_owned()),
        Yaml::Map(map) => {
            if map.shape != Shape::Short {
                return None;
            }
            let short = |field: &Field| {
                let plain = field.comment.is_none();
                let text = plain.then(|| one_line(&field.value, room))??;
                Some(format!("{}: {text}", quoted(&field.key)))
            };
            let fields: Vec<_> = map.fields.iter().map(short).collect::<Option<_>>()?;
            format!("{{ {} }}", fields.join(", "))
        }
    };
    (text.len() <= room).then_some(text)
}

fn in_brackets(items: &[String]) -> String {
    let items: Vec<_> = items.iter().map(|item| quoted(item)).collect();
    format!("[{}]", items.join(", "))
}
