//! Moves keys out of the `[cache]` table with the comments that belong to them. toml_edit keeps
//! every comment above an item in that item's prefix, so a removed item takes only the comment
//! block right above it. A comment a blank line further up belongs to what came before, so it
//! moves onto the next item that stays and keeps its place in the text.

use toml_edit::{Decor, DocumentMut, Item, RawString, Table};

/// What [`remove`] took out of a document.
#[derive(Default)]
pub(super) struct Removed {
    /// Each moved key and its value, in the table's order.
    pub(super) entries: Vec<(String, Item)>,
    /// The comments that went with them, and with the table when it went too.
    pub(super) dropped: Vec<String>,
}

/// Removes `names` from the `[cache]` table, and the table when that leaves it empty. A file that
/// moves no key keeps its table as it is, an empty one included.
pub(super) fn remove(doc: &mut DocumentMut, names: &[&str]) -> Removed {
    let mut out = Removed::default();
    let at = doc
        .get("cache")
        .and_then(Item::as_table)
        .and_then(Table::position);
    let Some(cache) = doc.get_mut("cache").and_then(Item::as_table_like_mut) else {
        return out;
    };
    let order: Vec<String> = cache.iter().map(|(key, _)| key.to_owned()).collect();
    if !order.iter().any(|key| names.contains(&key.as_str())) {
        return out;
    }
    let mut pending = String::new();
    for key in &order {
        if !names.contains(&key.as_str()) {
            if let Some(mut kept) = cache.key_mut(key) {
                prepend(kept.leaf_decor_mut(), &std::mem::take(&mut pending));
            }
            continue;
        }
        if let Some(name) = cache.key(key) {
            pending.push_str(&split_off(name.leaf_decor(), &mut out.dropped));
        }
        if let Some(entry) = cache.remove(key) {
            comments(&mut out.dropped, &entry.to_string());
            out.entries.push((key.clone(), entry));
        }
    }
    if cache.is_empty()
        && let Some(Item::Table(table)) = doc.remove("cache")
    {
        pending.insert_str(0, &split_off(table.decor(), &mut out.dropped));
    }
    carry(doc, at, &pending);
    out
}

/// The part of `decor`'s prefix that belongs to what came before. The comment block right above
/// the item, and the comments after it on its line, are added to `dropped`.
fn split_off(decor: &Decor, dropped: &mut Vec<String>) -> String {
    let prefix = text(decor.prefix());
    let body = &prefix[..prefix.rfind('\n').map_or(0, |at| at + 1)];
    let mut start = body.len();
    for line in body.split_inclusive('\n').rev() {
        if !line.trim_start().starts_with('#') {
            break;
        }
        start -= line.len();
    }
    comments(dropped, &prefix[start..]);
    comments(dropped, &text(decor.suffix()));
    prefix[..start].to_owned()
}

/// Puts `pending`, text from above removed items, in front of the first table header after the
/// position `at`, or at the end of the file when none follows.
fn carry(doc: &mut DocumentMut, at: Option<isize>, pending: &str) {
    if pending.is_empty() {
        return;
    }
    let mut next = None;
    visit(doc.as_table_mut(), &mut |table| {
        let after = table.position().filter(|&p| at.is_some_and(|at| p > at));
        if let Some(p) = after
            && next.is_none_or(|n| p < n)
        {
            next = Some(p);
        }
    });
    let mut done = false;
    if next.is_some() {
        visit(doc.as_table_mut(), &mut |table| {
            if !done && table.position() == next {
                prepend(table.decor_mut(), pending);
                done = true;
            }
        });
    }
    if !done {
        let end = format!("{}{pending}", text(Some(doc.trailing())));
        doc.set_trailing(end);
    }
}

/// Calls `each` on every table that has a header of its own, at any depth.
fn visit(table: &mut Table, each: &mut dyn FnMut(&mut Table)) {
    for (_, item) in table.iter_mut() {
        match item {
            Item::Table(child) => {
                if !child.is_implicit() {
                    each(child);
                }
                visit(child, each);
            }
            Item::ArrayOfTables(array) => {
                for child in array.iter_mut() {
                    each(child);
                    visit(child, each);
                }
            }
            _ => {}
        }
    }
}

fn prepend(decor: &mut Decor, front: &str) {
    if !front.is_empty() {
        let joined = format!("{front}{}", text(decor.prefix()));
        decor.set_prefix(joined);
    }
}

fn text(raw: Option<&RawString>) -> String {
    raw.and_then(RawString::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Adds every comment in `body` to `out`.
fn comments(out: &mut Vec<String>, body: &str) {
    let found = super::super::scan::extract_comments(body);
    out.extend(found.into_iter().map(|(_, comment)| comment.to_owned()));
}
