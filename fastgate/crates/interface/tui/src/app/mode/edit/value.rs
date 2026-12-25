//! A setting's values as JSON writes them and as a person reads them, the draft each kind of
//! setting starts from, and the edits a text field takes.

use super::{Draft, Opt};
use crate::app::act::Edit;
use crate::catalogue::{Entry, From, Kind, Layer, Value};
use serde_json::Value as Json;

/// The value the editor starts from: this layer's own, else the one in force.
pub(super) fn start(entry: &Entry, layer: Layer) -> Option<Json> {
    let held = entry.at(layer).cloned().or_else(|| entry.in_force())?;
    serde_json::from_str(&held.value).ok()
}

/// A value as a person reads it: a text without its quotes, a list's items with commas.
pub(crate) fn plain(value: &str) -> String {
    match serde_json::from_str(value) {
        Ok(Json::Array(items)) => items.iter().map(word).collect::<Vec<_>>().join(", "),
        Ok(one) => word(&one),
        Err(_) => value.to_owned(),
    }
}

/// One value as a person types it.
fn word(value: &Json) -> String {
    match value {
        Json::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Where a value comes from, in words.
pub(crate) fn place(from: &From) -> String {
    match from {
        From::Default => "the default".to_owned(),
        From::Layer(layer) => format!("the {} file", layer.name()),
        From::Other => "another project file".to_owned(),
        From::Env(name) | From::Flag(name) => name.clone(),
    }
}

/// A saved value as a person reads it.
pub(crate) fn said(value: &Value) -> String {
    match value {
        Value::Flag(on) => on.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Text(text) => text.clone(),
        Value::List(items) => items.join(", "),
    }
}

pub(super) fn draft(kind: &Kind, start: Option<&Json>) -> Draft {
    let text = start.map(word);
    match kind {
        Kind::Flag => {
            let on = start.and_then(Json::as_bool);
            let options = vec![flag(true), flag(false)];
            Draft::Pick {
                options,
                picked: usize::from(on == Some(false)),
            }
        }
        Kind::OneOf(values) => one_of(values, text.as_deref()),
        Kind::Number { .. } | Kind::Text { .. } => {
            let text = text.unwrap_or_default();
            let cursor = text.chars().count();
            Draft::Text { text, cursor }
        }
        Kind::List => Draft::List {
            // A file may write a list of one item as the item alone.
            items: match start {
                Some(Json::Array(items)) => items.iter().map(word).collect(),
                _ => text.into_iter().collect(),
            },
            cursor: 0,
        },
        Kind::Other => Draft::Nothing,
    }
}

fn flag(on: bool) -> Opt {
    Opt {
        value: Value::Flag(on),
        label: on.to_string(),
        says: if on { "on" } else { "off" }.to_owned(),
    }
}

fn one_of(values: &[(String, String)], now: Option<&str>) -> Draft {
    let options: Vec<Opt> = values
        .iter()
        .map(|(value, says)| Opt {
            value: Value::Text(value.clone()),
            label: value.clone(),
            says: says.clone(),
        })
        .collect();
    let picked = now
        .and_then(|now| values.iter().position(|(v, _)| v == now))
        .unwrap_or(0);
    Draft::Pick { options, picked }
}

/// The text as the value its kind takes, or what is wrong in words. A pattern the view cannot
/// read is left to the program, which refuses with its own words.
pub(super) fn checked(kind: &Kind, text: &str) -> Result<Value, String> {
    if text.is_empty() {
        return Err("Type a value, or pick Remove from this file.".to_owned());
    }
    match kind {
        Kind::Number { min, max } => number(text, *min, *max),
        _ => Ok(Value::Text(text.to_owned())),
    }
}

fn number(text: &str, min: Option<i64>, max: Option<i64>) -> Result<Value, String> {
    let range = match (min, max) {
        (Some(min), Some(max)) => format!("a whole number from {min} to {max}"),
        (Some(min), None) => format!("a whole number of at least {min}"),
        (None, Some(max)) => format!("a whole number of at most {max}"),
        (None, None) => "a whole number".to_owned(),
    };
    let n: i64 = text.parse().map_err(|_| format!("It takes {range}."))?;
    let inside = min.is_none_or(|min| n >= min) && max.is_none_or(|max| n <= max);
    inside
        .then_some(Value::Number(n))
        .ok_or_else(|| format!("It takes {range}."))
}

/// An edit at the cursor, which counts characters.
pub(super) fn edit_at(text: &mut String, cursor: &mut usize, edit: Edit) {
    let mut chars: Vec<char> = text.chars().collect();
    *cursor = (*cursor).min(chars.len());
    match edit {
        Edit::Add(c) if chars.len() < Edit::MOST && !c.is_control() => {
            chars.insert(*cursor, c);
            *cursor += 1;
        }
        Edit::Add(_) => {}
        Edit::Back if *cursor > 0 => {
            chars.remove(*cursor - 1);
            *cursor -= 1;
        }
        Edit::Back => {}
        Edit::Word => {
            let kept = chars[..*cursor].iter().rposition(|c| *c != ' ');
            let start = kept.map_or(0, |end| {
                chars[..end]
                    .iter()
                    .rposition(|c| *c == ' ')
                    .map_or(0, |s| s + 1)
            });
            chars.drain(start..*cursor);
            *cursor = start;
        }
        Edit::All => {
            chars.clear();
            *cursor = 0;
        }
    }
    *text = chars.into_iter().collect();
}
