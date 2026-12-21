//! Comments and spacing: what a table, a key or a list item takes along when it moves to another
//! file.

use toml_edit::{Array, Decor, Item, RawString, Table, Value};

/// A line with the comment lines above it.
#[derive(Debug, Default, Clone)]
pub(super) struct Commented {
    pub above: Vec<String>,
    pub text: String,
}

/// The comment lines in the space around a key, a value or a table's header.
pub(in crate::config::migrate) fn comments(raw: Option<&RawString>) -> Vec<String> {
    let text = raw.and_then(RawString::as_str).unwrap_or_default();
    let lines = text.lines().map(str::trim);
    lines
        .filter(|line| line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

pub(super) fn around(decor: &Decor) -> Vec<String> {
    let mut all = comments(decor.prefix());
    all.extend(comments(decor.suffix()));
    all
}

/// The comments that open a file: everything before its first key or header, up to the last blank
/// line there. They speak of the file and not of the first thing in it.
pub(in crate::config::migrate) fn head(text: &str) -> &str {
    let mut end = 0;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim();
        if !body.is_empty() && !body.starts_with('#') {
            return &text[..end];
        }
        at += line.len();
        if body.is_empty() {
            end = at;
        }
    }
    text
}

/// A block of comment lines as text, each on its own line.
pub(super) fn block(lines: &[String]) -> String {
    lines.iter().map(|line| format!("{line}\n")).collect()
}

/// Makes the table render where it is put and not where its old file had it.
pub(super) fn unplaced(table: &mut Table) {
    table.set_position(None);
    for (_, item) in table.iter_mut() {
        match item {
            Item::Table(table) => unplaced(table),
            Item::ArrayOfTables(tables) => tables.iter_mut().for_each(unplaced),
            _ => {}
        }
    }
}

/// The item as a table with its own header. An inline table's comments go above it.
pub(super) fn as_table(item: Item, above: Vec<String>) -> Option<Table> {
    let mut above = above;
    let inline = item.as_value().map(|value| around(value.decor()));
    let is_inline = inline.is_some();
    above.extend(inline.unwrap_or_default());
    let mut table = item.into_table().ok()?;
    table.set_dotted(false);
    table.set_implicit(false);
    if is_inline {
        for (mut key, item) in table.iter_mut() {
            let own = comments(key.leaf_decor().prefix());
            key.leaf_decor_mut().set_prefix(block(&own));
            key.leaf_decor_mut().set_suffix(" ");
            if let Some(value) = item.as_value_mut() {
                let after = comments(value.decor().suffix());
                let after: String = after.iter().map(|line| format!(" {line}")).collect();
                *value.decor_mut() = Decor::new(" ", after);
            }
        }
    }
    if !above.is_empty() {
        let held = table.decor().prefix().and_then(RawString::as_str);
        let prefix = format!("{}{}", held.unwrap_or_default(), block(&above));
        table.decor_mut().set_prefix(prefix);
    }
    Some(table)
}

/// One item per line, each below its comments.
pub(super) fn listed(items: Vec<Commented>, below: &[String]) -> Array {
    let mut array = Array::new();
    for item in items {
        let mut value = Value::from(item.text);
        *value.decor_mut() = Decor::new(format!("{}\n    ", indented(&item.above)), "");
        array.push_formatted(value);
    }
    array.set_trailing_comma(!array.is_empty());
    if !array.is_empty() || !below.is_empty() {
        array.set_trailing(format!("{}\n", indented(below)));
    }
    array
}

fn indented(lines: &[String]) -> String {
    lines.iter().map(|line| format!("\n    {line}")).collect()
}

/// The list's items with their comments, and the comments after the last one. A comment on an
/// item's own line counts as above it, because the next item's space holds it.
pub(super) fn items(array: &Array) -> Option<(Vec<Commented>, Vec<String>)> {
    let mut out: Vec<Commented> = Vec::new();
    let split = |raw: Option<&RawString>, out: &mut Vec<Commented>| {
        let text = raw.and_then(RawString::as_str).unwrap_or_default();
        let (same_line, below) = text.split_once('\n').unwrap_or((text, ""));
        let mut above = comments(Some(&RawString::from(below)));
        let own = comments(Some(&RawString::from(same_line)));
        match out.last_mut() {
            Some(last) => last.above.extend(own),
            None => above.splice(0..0, own).for_each(drop),
        }
        above
    };
    for value in array {
        let above = split(value.decor().prefix(), &mut out);
        let mut item = Commented {
            above,
            text: value.as_str()?.to_owned(),
        };
        item.above.extend(comments(value.decor().suffix()));
        out.push(item);
    }
    let below = split(Some(array.trailing()), &mut out);
    Some((out, below))
}

/// Puts a list of several paths one per line. A list its writer already broke over lines stays.
pub(super) fn one_per_line(item: &mut Item) {
    let Some(array) = item.as_array() else {
        return;
    };
    if array.len() < 2 || array.to_string().contains('\n') {
        return;
    }
    if let Some((items, below)) = items(array) {
        let decor = array.decor().clone();
        let mut array = listed(items, &below);
        *array.decor_mut() = decor;
        *item = Item::Value(Value::Array(array));
    }
}
