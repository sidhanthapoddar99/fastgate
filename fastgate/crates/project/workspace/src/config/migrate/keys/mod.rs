//! Old keys whose value changes with the name, so a rename alone cannot bring them to today's
//! form. Each change stays on the key's own line, and every other byte of the file stays.

pub(super) mod numbers;
pub(super) mod old_builds;
pub(super) mod share;

use std::ops::Range;
use toml_edit::{Document, Item, TableLike};

/// What becomes of a key.
enum To<'a> {
    Name(&'a str),
    Set { name: &'a str, value: &'a str },
    Gone,
}

/// `body` with the key at the dotted `path` changed. A comment after a key that goes stays, on the
/// line that the key leaves.
fn rewritten(body: &str, path: &[&str], to: &To<'_>) -> Result<String, String> {
    let doc = Document::parse(body).map_err(|e| e.to_string())?;
    let at = entry(&doc, path).ok_or_else(|| format!("`{}` was not found", path.join(".")))?;
    let (key, value) = (at.key, at.value);
    Ok(match to {
        To::Name(name) => format!("{}{name}{}", &body[..key.start], &body[key.end..]),
        To::Set { name, value: new } => format!(
            "{}{name}{}{new}{}",
            &body[..key.start],
            &body[key.end..value.start],
            &body[value.end..]
        ),
        To::Gone => match at.beside {
            Beside::Line => without_line(body, value),
            Beside::Next(next) => format!("{}{}", &body[..key.start], &body[next..]),
            Beside::Last(before) => format!("{}{}", &body[..before], &body[value.end..]),
            // Nothing else is in the inline table, so its own key goes.
            Beside::Alone => return rewritten(body, &path[..path.len() - 1], to),
        },
    })
}

struct Entry {
    key: Range<usize>,
    value: Range<usize>,
    beside: Beside,
}

/// What stands beside a key.
enum Beside {
    /// Nothing: it has a line of its own.
    Line,
    /// In an inline table, the entry after it starts here.
    Next(usize),
    /// It is the last of an inline table, and the entry before it ends here.
    Last(usize),
    /// It is the only entry of an inline table.
    Alone,
}

fn entry(doc: &Document<&str>, path: &[&str]) -> Option<Entry> {
    let (name, parents) = path.split_last()?;
    let mut table: &dyn TableLike = doc.as_table();
    let mut inline = false;
    for step in parents {
        let item = table.get(step)?;
        inline |= item.is_inline_table();
        table = item.as_table_like()?;
    }
    let (key, item) = table.get_key_value(name)?;
    let (key, value) = (key.span()?, item.span()?);
    let beside = if inline {
        beside(table, name)?
    } else {
        Beside::Line
    };
    Some(Entry { key, value, beside })
}

fn beside(table: &dyn TableLike, name: &str) -> Option<Beside> {
    let names: Vec<&str> = table.iter().map(|(name, _)| name).collect();
    let at = names.iter().position(|held| *held == name)?;
    if let Some(next) = names.get(at + 1) {
        let (key, _) = table.get_key_value(next)?;
        return Some(Beside::Next(key.span()?.start));
    }
    let Some(before) = at.checked_sub(1) else {
        return Some(Beside::Alone);
    };
    let last = table.get(names[before]).and_then(Item::span)?;
    Some(Beside::Last(last.end))
}

/// `body` without the line of the key whose value stands at `value`, and without the header above
/// it when that is left with nothing below it and says nothing itself.
fn without_line(body: &str, value: Range<usize>) -> String {
    let line = body[..value.start].rfind('\n').map_or(0, |end| end + 1);
    let after = &body[value.end..];
    let (rest, below) = after.split_at(after.find('\n').map_or(after.len(), |at| at + 1));
    let (above, rest) = (&body[..line], rest.trim_start());
    match headless(above, below).filter(|_| rest.is_empty()) {
        Some(text) => text,
        None => format!("{above}{rest}{below}"),
    }
}

/// `above` and `below` without the empty table whose header ends `above`, or `None` when something
/// is left in the table or a comment belongs to it.
fn headless(above: &str, below: &str) -> Option<String> {
    let held = above.trim_end();
    let (before, header) = held.split_at(held.rfind('\n').map_or(0, |end| end + 1));
    let next = below.trim_start();
    let empty = next.is_empty() || next.starts_with('[');
    let told = before.lines().next_back();
    let told = told.is_some_and(|line| line.trim_start().starts_with('#'));
    if !header.trim_start().starts_with('[') || header.contains('#') || !empty || told {
        return None;
    }
    Some(match next.is_empty() {
        true if before.trim().is_empty() => String::new(),
        // The blank lines above the last table go with it.
        true => format!("{}{}", before.trim_end(), line_end(before)),
        false => format!("{before}{next}"),
    })
}

fn line_end(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

#[cfg(test)]
mod tests;
