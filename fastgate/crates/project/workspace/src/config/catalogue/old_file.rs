//! Sets one key in the text of a TOML file of the form before 0.9, for the settings pages in a
//! project that still has one.

use crate::config::load::migrate::older_names;

/// `text` with the value at the dotted `path`, such as `["target", "web", "timeout"]`, set to
/// `to`, or removed with `None`. Tables on the way are made: the last as a `[target.web]` header,
/// the ones above it implicit, or inline inside an inline table. A value set in place keeps the
/// comment after it. A removal that leaves a table with nothing in it drops the table, so no
/// header stands empty, unless a comment sits above it. An older name that the file holds in place
/// of the key goes too, because a load refuses a file that sets a key by both.
pub(super) fn edited_at(
    text: &str,
    path: &[&str],
    to: Option<toml_edit::Value>,
) -> Result<String, String> {
    let Some((last, parents)) = path.split_last() else {
        return Err("a key needs a name".to_owned());
    };
    let mut doc = parse(text)?;
    match to {
        Some(mut value) => {
            let table = made(&mut doc, parents)?;
            match table.get_mut(last) {
                Some(toml_edit::Item::Value(old)) => {
                    *value.decor_mut() = old.decor().clone();
                    *old = value;
                }
                Some(_) => return Err(format!("`{}` is a table, not a value", path.join("."))),
                None => {
                    table.insert(last, toml_edit::Item::Value(value));
                    tidy_inline(doc.as_item_mut(), parents);
                }
            }
        }
        None => removed(doc.as_item_mut(), path),
    }
    for older in older_names(&path.join(".")) {
        let path: Vec<&str> = older.split('.').collect();
        removed(doc.as_item_mut(), &path);
    }
    Ok(doc.to_string())
}

/// An inline table that took a key is spaced as one: the old last value's trailing space would
/// stand before the new comma. A table under a header keeps its own spacing and comments.
fn tidy_inline(item: &mut toml_edit::Item, parents: &[&str]) {
    let mut at = Some(item);
    for step in parents {
        at = at.and_then(|item| item.get_mut(*step));
    }
    if let Some(toml_edit::Item::Value(toml_edit::Value::InlineTable(table))) = at {
        table.fmt();
    }
}

/// Whether two texts set the same values, whatever their spelling and comments.
pub(super) fn same_values(a: &str, b: &str) -> bool {
    let read = |text: &str| toml::from_str::<toml::Table>(text).ok();
    matches!((read(a), read(b)), (Some(a), Some(b)) if a == b)
}

/// The table at `parents`, made where it is missing.
fn made<'a>(
    doc: &'a mut toml_edit::DocumentMut,
    parents: &[&str],
) -> Result<&'a mut dyn toml_edit::TableLike, String> {
    if let Some(first) = parents.first()
        && !doc.contains_key(first)
    {
        add_table(doc, first);
        if let Some(table) = doc.get_mut(first).and_then(toml_edit::Item::as_table_mut) {
            table.set_implicit(parents.len() > 1);
        }
    }
    let mut here: &mut toml_edit::Item = doc.as_item_mut();
    for (n, step) in parents.iter().enumerate() {
        let inline = matches!(here, toml_edit::Item::Value(_));
        let not_table = || format!("`{}` is not a table", parents[..=n].join("."));
        let table = here.as_table_like_mut().ok_or_else(not_table)?;
        if !table.contains_key(step) {
            table.insert(step, empty_table(inline, n + 1 < parents.len()));
        }
        here = table.get_mut(step).ok_or_else(not_table)?;
    }
    let whole = || format!("`{}` is not a table", parents.join("."));
    here.as_table_like_mut().ok_or_else(whole)
}

fn empty_table(inline: bool, implicit: bool) -> toml_edit::Item {
    if inline {
        return toml_edit::Item::Value(
            toml_edit::Value::InlineTable(toml_edit::InlineTable::new()),
        );
    }
    let mut table = toml_edit::Table::new();
    table.set_implicit(implicit);
    toml_edit::Item::Table(table)
}

/// Removes the key at `path`, and each table on the way that is left with nothing in it and no
/// comment above it.
fn removed(item: &mut toml_edit::Item, path: &[&str]) {
    let (Some(table), Some((step, rest))) = (item.as_table_like_mut(), path.split_first()) else {
        return;
    };
    if rest.is_empty() {
        table.remove(step);
        return;
    }
    let Some(child) = table.get_mut(step) else {
        return;
    };
    removed(child, rest);
    if bare(child) {
        table.remove(step);
    }
}

/// A table with no key and no comment of its own.
fn bare(item: &toml_edit::Item) -> bool {
    match item {
        toml_edit::Item::Table(t) => {
            let said = t
                .decor()
                .prefix()
                .and_then(|p| p.as_str())
                .unwrap_or_default();
            t.is_empty() && !said.contains('#')
        }
        toml_edit::Item::Value(toml_edit::Value::InlineTable(t)) => t.is_empty(),
        _ => false,
    }
}

/// Adds an empty `[name]` at the end. Comments after the last key of the file, such as the starter
/// file's commented-out settings, stay above it, so they keep their place at the end of what was
/// there.
fn add_table(doc: &mut toml_edit::DocumentMut, name: &str) {
    let trailing = doc.trailing().as_str().unwrap_or_default().to_owned();
    let mut table = toml_edit::Table::new();
    if !trailing.is_empty() {
        table.decor_mut().set_prefix(trailing);
        doc.set_trailing("");
    }
    doc.insert(name, toml_edit::Item::Table(table));
}

fn parse(text: &str) -> Result<toml_edit::DocumentMut, String> {
    text.parse()
        .map_err(|e: toml_edit::TomlError| format!("it does not parse: {e}"))
}
