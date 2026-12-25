//! Changes one value in the text of a YAML file that a person wrote, and keeps the comments, the
//! order and the layout of everything else. `fastgate setup` and the settings pages use it.
//!
//! Only the text of the value itself is replaced. What came out is read again and compared with
//! what was meant, so a file is never damaged: a place that can't be changed this way is an error
//! that names its line.

mod list;
mod place;
mod places;
#[cfg(test)]
mod tests;

use crate::config::form::yaml::{Map, Yaml, document};
use places::{Held, Place};
use serde_json::Value as Json;
use std::fmt;
use std::ops::Range;

/// A value that a settings file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    Text(String),
    Flag(bool),
    Number(i64),
}

impl Setting {
    fn json(&self) -> Json {
        match self {
            Self::Text(text) => text.as_str().into(),
            Self::Flag(on) => (*on).into(),
            Self::Number(number) => (*number).into(),
        }
    }
}

impl fmt::Display for Setting {
    /// As YAML writes it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&written(&self.json()))
    }
}

/// Sets `key`, with dots, such as `reserve.cpu`, to a value, or removes it with `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit<'a> {
    pub key: &'a str,
    pub to: Option<Setting>,
}

/// Why a file has to be changed by hand, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByHand {
    pub line: usize,
    pub why: String,
}

impl ByHand {
    fn at(line: usize, why: impl Into<String>) -> Self {
        let why = why.into();
        Self { line, why }
    }
}

impl fmt::Display for ByHand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}; change line {} by hand", self.why, self.line)
    }
}

/// The value that `text` gives `key`, or `None` when it sets none. A list or a map is an error,
/// because no setting that is asked for here takes one.
pub fn value(text: &str, key: &str) -> Result<Option<Setting>, ByHand> {
    let Some(root) = places::read(text)? else {
        return Ok(None);
    };
    let (mut here, mut line) = (&root, root.line);
    for step in key.split('.') {
        let Held::Map { fields, .. } = &here.held else {
            return Err(ByHand::at(
                line,
                format!("`{key}` stands below a plain value"),
            ));
        };
        let Some(field) = fields.iter().find(|field| field.name == step) else {
            return Ok(None);
        };
        (here, line) = (&field.value, field.line);
    }
    let setting = match here.plain() {
        Json::String(text) => Some(Setting::Text(text)),
        Json::Bool(on) => Some(Setting::Flag(on)),
        Json::Number(number) => number.as_i64().map(Setting::Number),
        _ => None,
    };
    let why = || format!("`{key}` is not a text, a true or false, or a whole number");
    setting.map(Some).ok_or_else(|| ByHand::at(line, why()))
}

/// `text` with every edit made, each as [`edited_at`] makes it.
pub fn edited(text: &str, edits: &[Edit<'_>]) -> Result<String, ByHand> {
    edits.iter().try_fold(text.to_owned(), |text, edit| {
        let path: Vec<&str> = edit.key.split('.').collect();
        edited_at(&text, &path, edit.to.as_ref().map(Setting::json).as_ref())
    })
}

/// `text` with the value at `path`, such as `["checks", "limit"]`, set to `to`, or removed with
/// `None`. Maps on the way are made. A removal that leaves a map with nothing in it removes the
/// map too, because a key without a value is an error. A file that says so already stays as it is.
pub fn edited_at(text: &str, path: &[&str], to: Option<&Json>) -> Result<String, ByHand> {
    let root = places::read(text)?;
    let held = plain(root.as_ref());
    let mut wanted = held.clone();
    match to {
        Some(value) => put(&mut wanted, path, value),
        None => drop(take(&mut wanted, path)),
    }
    if wanted == held {
        return Ok(text.to_owned());
    }
    let mut whole = text.to_owned();
    if !text.is_empty() && !text.ends_with('\n') {
        whole.push_str(newline(text));
    }
    let splices = match to {
        Some(value) => place::set(&whole, root.as_ref(), path, value)?,
        None => place::removed(&whole, root.as_ref(), path)?,
    };
    let new = applied(&whole, splices);
    if places::read(&new).is_ok_and(|now| plain(now.as_ref()) == wanted) {
        return Ok(new);
    }
    let line = root
        .as_ref()
        .map_or(1, |root| place::nearest_line(root, path));
    let why = format!(
        "`{}` can't be changed without the rest of the line",
        path.join(".")
    );
    Err(ByHand::at(line, why))
}

/// Text that takes the place of `at`.
struct Splice {
    at: Range<usize>,
    with: String,
}

fn applied(text: &str, mut splices: Vec<Splice>) -> String {
    splices.sort_by_key(|splice| (splice.at.start, splice.at.end));
    let mut out = String::with_capacity(text.len() + 64);
    let mut from = 0;
    for splice in splices {
        out.push_str(&text[from..splice.at.start.max(from)]);
        out.push_str(&splice.with);
        from = splice.at.end.max(from);
    }
    out.push_str(&text[from..]);
    out
}

/// How the file ends its lines.
fn newline(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// `key: value` on one line, however long.
fn entry(key: &str, value: Yaml) -> String {
    let mut map = Map::default();
    map.put(key, value);
    document(&[], &map.into()).trim_end().to_owned()
}

/// The value alone, as it stands behind its key.
fn written(value: &Json) -> String {
    let line = entry("k", yaml(value));
    line.strip_prefix("k: ").unwrap_or(&line).to_owned()
}

fn yaml(value: &Json) -> Yaml {
    let word = |item: &Json| {
        item.as_str()
            .map_or_else(|| item.to_string(), str::to_owned)
    };
    match value {
        Json::Bool(on) => (*on).into(),
        Json::Number(number) if number.is_i64() => Yaml::Number(number.as_i64().unwrap_or(0)),
        Json::Array(items) => Yaml::Words(items.iter().map(word).collect()),
        other => word(other).into(),
    }
}

fn plain(root: Option<&Place>) -> Json {
    root.map_or_else(|| Json::Object(Default::default()), Place::plain)
}

fn put(root: &mut Json, path: &[&str], value: &Json) {
    let mut here = root;
    for step in path {
        if !here.is_object() {
            *here = Json::Object(Default::default());
        }
        here = &mut here[*step];
    }
    *here = value.clone();
}

/// Takes `path` out, with each map that is left empty. Says whether `root` itself is empty now.
fn take(root: &mut Json, path: &[&str]) -> bool {
    let (Some(map), Some((step, rest))) = (root.as_object_mut(), path.split_first()) else {
        return false;
    };
    let gone = match map.get_mut(*step) {
        Some(_) if rest.is_empty() => true,
        Some(inner) => take(inner, rest),
        None => false,
    };
    if gone {
        map.remove(*step);
    }
    gone && map.is_empty()
}
